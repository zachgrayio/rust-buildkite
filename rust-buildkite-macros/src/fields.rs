use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{Error, Ident, LitStr, Result, Token, braced, bracketed, parse::ParseStream};

use crate::value::{DynamicValue, NestedValue};

#[derive(Clone)]
pub(crate) enum DependsOnEntry {
    String(DynamicValue, proc_macro2::Span),
    Object {
        step: DynamicValue,
        span: proc_macro2::Span,
        allow_failure: bool,
    },
    Spread(Box<syn::Expr>, proc_macro2::Span),
    Runtime(Box<syn::Expr>, proc_macro2::Span),
}

impl DependsOnEntry {
    pub(crate) fn step(&self) -> Option<&str> {
        match self {
            DependsOnEntry::String(DynamicValue::Literal(s), _)
            | DependsOnEntry::Object {
                step: DynamicValue::Literal(s),
                ..
            } => Some(s),
            _ => None,
        }
    }

    pub(crate) fn span(&self) -> proc_macro2::Span {
        match self {
            DependsOnEntry::String(_, span)
            | DependsOnEntry::Object { span, .. }
            | DependsOnEntry::Spread(_, span)
            | DependsOnEntry::Runtime(_, span) => *span,
        }
    }

    /// Parses either `runtime!(expr)` or `[item, ..spread, ...]`.
    pub(crate) fn parse_field(
        input: ParseStream,
        out: &mut Vec<DependsOnEntry>,
        explicit_empty: &mut bool,
    ) -> Result<()> {
        if input.peek(Ident) {
            let ident: Ident = input.parse()?;
            if ident == "runtime" {
                input.parse::<Token![!]>()?;
                let rt_content;
                syn::parenthesized!(rt_content in input);
                let expr: syn::Expr = rt_content.parse()?;
                out.push(DependsOnEntry::Runtime(Box::new(expr), ident.span()));
                return Ok(());
            }
            return Err(Error::new(
                ident.span(),
                format!("expected [...] or runtime!(...), got '{}'", ident),
            ));
        }
        let deps_content;
        bracketed!(deps_content in input);
        if deps_content.is_empty() {
            *explicit_empty = true;
        }
        while !deps_content.is_empty() {
            if deps_content.peek(Token![..]) {
                let dots: Token![..] = deps_content.parse()?;
                let expr: syn::Expr = deps_content.parse()?;
                out.push(DependsOnEntry::Spread(Box::new(expr), dots.spans[0]));
            } else {
                out.push(DependsOnEntry::parse(&deps_content)?);
            }
            if deps_content.peek(Token![,]) {
                deps_content.parse::<Token![,]>()?;
            }
        }
        Ok(())
    }

    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(syn::token::Brace) {
            let obj;
            braced!(obj in input);
            let mut step: Option<(DynamicValue, proc_macro2::Span)> = None;
            let mut allow_failure = false;
            while !obj.is_empty() {
                let key: Ident = obj.parse()?;
                obj.parse::<Token![:]>()?;
                match key.to_string().as_str() {
                    "step" => {
                        let span = obj.span();
                        let val = DynamicValue::parse(&obj)?;
                        step = Some((val, span));
                    }
                    "allow_failure" => {
                        let lit: syn::LitBool = obj.parse()?;
                        allow_failure = lit.value();
                    }
                    other => {
                        return Err(Error::new(
                            key.span(),
                            format!(
                                "unknown depends_on object field '{}'; expected 'step' or 'allow_failure'",
                                other
                            ),
                        ));
                    }
                }
                if obj.peek(Token![,]) {
                    obj.parse::<Token![,]>()?;
                }
            }
            let (step, span) = step.ok_or_else(|| {
                Error::new(obj.span(), "depends_on object requires a 'step' field")
            })?;
            Ok(DependsOnEntry::Object {
                step,
                span,
                allow_failure,
            })
        } else {
            let span = input.span();
            let val = DynamicValue::parse(input)?;
            Ok(DependsOnEntry::String(val, span))
        }
    }

    pub(crate) fn to_tokens(&self) -> TokenStream2 {
        match self {
            DependsOnEntry::String(s, _) => {
                let s_tokens = s.to_tokens();
                quote! { ::rust_buildkite::DependsOnListItem::String((#s_tokens).to_string()) }
            }
            DependsOnEntry::Object {
                step,
                allow_failure,
                ..
            } => {
                let step_tokens = step.to_tokens();
                quote! {
                    ::rust_buildkite::DependsOnListItem::Object {
                        step: Some((#step_tokens).to_string()),
                        allow_failure: #allow_failure,
                    }
                }
            }
            DependsOnEntry::Spread(..) | DependsOnEntry::Runtime(..) => {
                unreachable!("DependsOnEntry::Spread/Runtime must be emitted via list_tokens")
            }
        }
    }

    pub(crate) fn list_tokens(entries: &[DependsOnEntry], explicit_empty: bool) -> TokenStream2 {
        if entries.is_empty() && !explicit_empty {
            return quote! {};
        }
        if let [DependsOnEntry::Runtime(expr, _)] = entries {
            return quote! {
                .depends_on(::rust_buildkite::macro_support::IntoDependsOn::into_depends_on(#expr))
            };
        }
        let has_spread = entries
            .iter()
            .any(|e| matches!(e, DependsOnEntry::Spread(..) | DependsOnEntry::Runtime(..)));
        if !has_spread {
            let deps: Vec<TokenStream2> = entries.iter().map(DependsOnEntry::to_tokens).collect();
            return quote! {
                .depends_on(Some(::rust_buildkite::DependsOn::DependsOnList(
                    ::rust_buildkite::DependsOnList(vec![
                        #(#deps),*
                    ])
                )))
            };
        }
        let pushes: Vec<TokenStream2> = entries
            .iter()
            .map(|e| match e {
                DependsOnEntry::Spread(expr, _) | DependsOnEntry::Runtime(expr, _) => quote! {
                    __deps.extend(
                        (#expr).into_iter().map(
                            ::rust_buildkite::macro_support::IntoDependsOnItem::into_depends_on_item
                        )
                    );
                },
                other => {
                    let item = other.to_tokens();
                    quote! { __deps.push(#item); }
                }
            })
            .collect();
        quote! {
            .depends_on({
                let mut __deps: ::std::vec::Vec<::rust_buildkite::DependsOnListItem> =
                    ::std::vec::Vec::new();
                #(#pushes)*
                if __deps.is_empty() {
                    ::std::option::Option::None
                } else {
                    ::std::option::Option::Some(::rust_buildkite::DependsOn::DependsOnList(
                        ::rust_buildkite::DependsOnList(__deps)
                    ))
                }
            })
        }
    }
}

#[derive(Clone)]
pub(crate) enum TimeoutValue {
    Literal(syn::LitInt),
    Runtime(Box<syn::Expr>),
}

impl TimeoutValue {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(Ident) {
            let ident: Ident = input.parse()?;
            if ident == "runtime" {
                input.parse::<Token![!]>()?;
                let rt_content;
                syn::parenthesized!(rt_content in input);
                let expr: syn::Expr = rt_content.parse()?;
                return Ok(TimeoutValue::Runtime(Box::new(expr)));
            }
            return Err(Error::new(
                ident.span(),
                format!("expected integer literal or runtime!(...), got '{}'", ident),
            ));
        }
        Ok(TimeoutValue::Literal(input.parse()?))
    }

    pub(crate) fn to_tokens(&self) -> TokenStream2 {
        match self {
            TimeoutValue::Literal(lit) => quote! {
                .timeout_in_minutes(Some(::std::num::NonZeroU64::new(#lit).expect("timeout must be > 0")))
            },
            TimeoutValue::Runtime(expr) => quote! {
                .timeout_in_minutes(
                    ::rust_buildkite::macro_support::IntoTimeout::into_timeout(#expr)
                )
            },
        }
    }
}

#[derive(Clone)]
pub(crate) enum ConcurrencyValue {
    Literal(syn::LitInt),
    Runtime(Box<syn::Expr>),
}

impl ConcurrencyValue {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(Ident) {
            let ident: Ident = input.parse()?;
            if ident == "runtime" {
                input.parse::<Token![!]>()?;
                let rt_content;
                syn::parenthesized!(rt_content in input);
                let expr: syn::Expr = rt_content.parse()?;
                return Ok(ConcurrencyValue::Runtime(Box::new(expr)));
            }
            return Err(Error::new(
                ident.span(),
                format!("expected integer literal or runtime!(...), got '{}'", ident),
            ));
        }
        Ok(ConcurrencyValue::Literal(input.parse()?))
    }

    pub(crate) fn to_tokens(&self) -> TokenStream2 {
        match self {
            ConcurrencyValue::Literal(lit) => quote! { .concurrency(Some(#lit)) },
            ConcurrencyValue::Runtime(expr) => quote! {
                .concurrency(
                    ::rust_buildkite::macro_support::IntoConcurrency::into_concurrency(#expr)
                )
            },
        }
    }
}

#[derive(Clone)]
pub(crate) enum ArtifactPathEntry {
    Literal(LitStr),
    Spread(Box<syn::Expr>),
}

impl ArtifactPathEntry {
    pub(crate) fn parse_field(input: ParseStream, out: &mut Vec<ArtifactPathEntry>) -> Result<()> {
        if input.peek(Ident) {
            let ident: Ident = input.parse()?;
            if ident == "runtime" {
                input.parse::<Token![!]>()?;
                let rt_content;
                syn::parenthesized!(rt_content in input);
                let expr: syn::Expr = rt_content.parse()?;
                out.push(ArtifactPathEntry::Spread(Box::new(expr)));
                return Ok(());
            }
            return Err(Error::new(
                ident.span(),
                format!("expected [...] or runtime!(...), got '{}'", ident),
            ));
        }
        let paths_content;
        bracketed!(paths_content in input);
        while !paths_content.is_empty() {
            if paths_content.peek(Token![..]) {
                paths_content.parse::<Token![..]>()?;
                let expr: syn::Expr = paths_content.parse()?;
                out.push(ArtifactPathEntry::Spread(Box::new(expr)));
            } else {
                let path: LitStr = paths_content.parse()?;
                out.push(ArtifactPathEntry::Literal(path));
            }
            if paths_content.peek(Token![,]) {
                paths_content.parse::<Token![,]>()?;
            }
        }
        Ok(())
    }

    pub(crate) fn list_tokens(entries: &[ArtifactPathEntry]) -> TokenStream2 {
        if entries.is_empty() {
            return quote! {};
        }
        let has_spread = entries
            .iter()
            .any(|e| matches!(e, ArtifactPathEntry::Spread(_)));
        if !has_spread {
            let paths: Vec<&LitStr> = entries
                .iter()
                .map(|e| match e {
                    ArtifactPathEntry::Literal(l) => l,
                    ArtifactPathEntry::Spread(_) => unreachable!(),
                })
                .collect();
            return quote! {
                .artifact_paths(Some(::rust_buildkite::CommandStepArtifactPaths::Array(vec![
                    #(#paths.to_string()),*
                ])))
            };
        }
        let pushes: Vec<TokenStream2> = entries
            .iter()
            .map(|e| match e {
                ArtifactPathEntry::Literal(l) => quote! { __paths.push(#l.to_string()); },
                ArtifactPathEntry::Spread(expr) => quote! {
                    __paths.extend((#expr).into_iter().map(|__p| __p.to_string()));
                },
            })
            .collect();
        quote! {
            .artifact_paths({
                let mut __paths: ::std::vec::Vec<::std::string::String> = ::std::vec::Vec::new();
                #(#pushes)*
                if __paths.is_empty() {
                    ::std::option::Option::None
                } else {
                    ::std::option::Option::Some(
                        ::rust_buildkite::CommandStepArtifactPaths::Array(__paths)
                    )
                }
            })
        }
    }
}

#[derive(Clone)]
pub(crate) enum SoftFailExitStatusDef {
    Integer(i64),
    Any,
}

#[derive(Clone, Default)]
pub(crate) enum SoftFailDef {
    #[default]
    None,
    Bool(bool),
    List(Vec<SoftFailExitStatusDef>),
    Runtime(Box<syn::Expr>),
}

impl SoftFailDef {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(Ident) {
            let ident: Ident = input.parse()?;
            if ident == "runtime" {
                input.parse::<Token![!]>()?;
                let rt_content;
                syn::parenthesized!(rt_content in input);
                let expr: syn::Expr = rt_content.parse()?;
                return Ok(SoftFailDef::Runtime(Box::new(expr)));
            }
            return Err(Error::new(
                ident.span(),
                format!("expected bool, [...], or runtime!(...), got '{}'", ident),
            ));
        }
        if input.peek(syn::token::Bracket) {
            let list;
            bracketed!(list in input);
            let mut entries = Vec::new();
            while !list.is_empty() {
                let obj;
                braced!(obj in list);
                let mut exit_status: Option<SoftFailExitStatusDef> = None;
                while !obj.is_empty() {
                    let key: Ident = obj.parse()?;
                    obj.parse::<Token![:]>()?;
                    match key.to_string().as_str() {
                        "exit_status" => {
                            if obj.peek(LitStr) {
                                let lit: LitStr = obj.parse()?;
                                if lit.value() == "*" {
                                    exit_status = Some(SoftFailExitStatusDef::Any);
                                } else {
                                    return Err(Error::new(
                                        lit.span(),
                                        "soft_fail exit_status string must be \"*\"",
                                    ));
                                }
                            } else {
                                let lit: syn::LitInt = obj.parse()?;
                                let code: i64 = lit.base10_parse()?;
                                exit_status = Some(SoftFailExitStatusDef::Integer(code));
                            }
                        }
                        other => {
                            return Err(Error::new(
                                key.span(),
                                format!(
                                    "unknown soft_fail object field '{}'; expected 'exit_status'",
                                    other
                                ),
                            ));
                        }
                    }
                    if obj.peek(Token![,]) {
                        obj.parse::<Token![,]>()?;
                    }
                }
                let status = exit_status.ok_or_else(|| {
                    Error::new(obj.span(), "soft_fail object requires 'exit_status'")
                })?;
                entries.push(status);
                if list.peek(Token![,]) {
                    list.parse::<Token![,]>()?;
                }
            }
            Ok(SoftFailDef::List(entries))
        } else {
            let val: syn::LitBool = input.parse()?;
            Ok(SoftFailDef::Bool(val.value()))
        }
    }

    pub(crate) fn to_tokens(&self) -> TokenStream2 {
        match self {
            SoftFailDef::None | SoftFailDef::Bool(false) => quote! {},
            SoftFailDef::Bool(true) => {
                quote! { .soft_fail(Some(::rust_buildkite::SoftFail::Boolean(true))) }
            }
            SoftFailDef::Runtime(expr) => quote! {
                .soft_fail(
                    ::rust_buildkite::macro_support::IntoSoftFail::into_soft_fail(#expr)
                )
            },
            SoftFailDef::List(entries) => {
                let items: Vec<TokenStream2> = entries
                    .iter()
                    .map(|e| match e {
                        SoftFailExitStatusDef::Integer(n) => quote! {
                            ::rust_buildkite::SoftFailObject {
                                exit_status: Some(::rust_buildkite::SoftFailObjectExitStatus::Integer(#n)),
                            }
                        },
                        SoftFailExitStatusDef::Any => quote! {
                            ::rust_buildkite::SoftFailObject {
                                exit_status: Some(::std::convert::TryFrom::try_from("*").expect("valid wildcard exit_status")),
                            }
                        },
                    })
                    .collect();
                quote! {
                    .soft_fail(Some(::rust_buildkite::SoftFail::SoftFailList(
                        ::rust_buildkite::SoftFailList(vec![#(#items),*])
                    )))
                }
            }
        }
    }
}

/// Cache configuration for command steps (string, array of paths, or named/sized volume object)
#[derive(Clone)]
pub(crate) enum CacheConfig {
    String(LitStr),
    Array(Vec<LitStr>),
    Object {
        name: Option<LitStr>,
        paths: Vec<LitStr>,
        size: Option<LitStr>,
    },
}

impl CacheConfig {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(LitStr) {
            return Ok(Self::String(input.parse()?));
        }
        if input.peek(syn::token::Bracket) {
            let cache_content;
            bracketed!(cache_content in input);
            let mut paths = Vec::new();
            while !cache_content.is_empty() {
                paths.push(cache_content.parse::<LitStr>()?);
                if cache_content.peek(Token![,]) {
                    cache_content.parse::<Token![,]>()?;
                }
            }
            return Ok(Self::Array(paths));
        }
        if input.peek(syn::token::Brace) {
            let obj_content;
            braced!(obj_content in input);
            let mut name: Option<LitStr> = None;
            let mut paths: Option<Vec<LitStr>> = None;
            let mut size: Option<LitStr> = None;

            while !obj_content.is_empty() {
                let key: Ident = obj_content.parse()?;
                obj_content.parse::<Token![:]>()?;
                match key.to_string().as_str() {
                    "name" => {
                        name = Some(obj_content.parse()?);
                    }
                    "paths" => {
                        let paths_content;
                        bracketed!(paths_content in obj_content);
                        let mut list = Vec::new();
                        while !paths_content.is_empty() {
                            list.push(paths_content.parse::<LitStr>()?);
                            if paths_content.peek(Token![,]) {
                                paths_content.parse::<Token![,]>()?;
                            }
                        }
                        paths = Some(list);
                    }
                    "size" => {
                        let lit: LitStr = obj_content.parse()?;
                        let val = lit.value();
                        let valid = val.len() >= 2
                            && val.ends_with('g')
                            && val[..val.len() - 1].bytes().all(|b| b.is_ascii_digit());
                        if !valid {
                            return Err(Error::new(
                                lit.span(),
                                "cache size must match `^\\d+g$` (e.g. \"20g\", \"100g\")",
                            ));
                        }
                        size = Some(lit);
                    }
                    other => {
                        return Err(Error::new(
                            key.span(),
                            format!(
                                "unknown cache field `{other}`; expected `name`, `paths`, or `size`"
                            ),
                        ));
                    }
                }
                if obj_content.peek(Token![,]) {
                    obj_content.parse::<Token![,]>()?;
                }
            }

            let paths = paths.ok_or_else(|| {
                Error::new(obj_content.span(), "cache object requires `paths: [...]`")
            })?;
            return Ok(Self::Object { name, paths, size });
        }
        Err(input.error("expected cache path string, array `[...]`, or object `{ paths: [...] }`"))
    }

    pub(crate) fn to_tokens(&self) -> TokenStream2 {
        match self {
            Self::String(s) => quote! { ::rust_buildkite::Cache::String(#s.to_string()) },
            Self::Array(paths) => quote! {
                ::rust_buildkite::Cache::Array(vec![#(#paths.to_string()),*])
            },
            Self::Object { name, paths, size } => {
                let name_tokens = match name {
                    Some(n) => quote! { Some(#n.to_string()) },
                    None => quote! { None },
                };
                let size_tokens = match size {
                    Some(s) => quote! {
                        Some(#s.parse::<::rust_buildkite::CacheObjectSize>().expect("validated cache size"))
                    },
                    None => quote! { None },
                };
                quote! {
                    ::rust_buildkite::Cache::Object {
                        name: #name_tokens,
                        paths: vec![#(#paths.to_string()),*],
                        size: #size_tokens,
                    }
                }
            }
        }
    }
}

/// Retry configuration for command steps
#[derive(Clone, Default)]
pub(crate) struct RetryConfig {
    pub(crate) automatic: Option<NestedValue>,
    pub(crate) manual: Option<NestedValue>,
}

/// Skip value - can be bool or string reason
#[derive(Clone)]
pub(crate) enum SkipValue {
    Bool(bool),
    Reason(String),
}

/// Field definition for block/input steps
#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum FieldDef {
    Text(TextFieldDef),
    Select(SelectFieldDef),
    Spread(Box<syn::Expr>),
}

/// Text field for block/input steps
#[derive(Clone, Default)]
pub(crate) struct TextFieldDef {
    pub(crate) key: Option<DynamicValue>,
    pub(crate) text: Option<DynamicValue>,
    pub(crate) hint: Option<DynamicValue>,
    pub(crate) required: Option<bool>,
    pub(crate) default: Option<DynamicValue>,
    pub(crate) format: Option<DynamicValue>,
}

/// Select field for block/input steps
#[derive(Clone, Default)]
pub(crate) struct SelectFieldDef {
    pub(crate) key: Option<DynamicValue>,
    pub(crate) select: Option<DynamicValue>,
    pub(crate) hint: Option<DynamicValue>,
    pub(crate) required: Option<bool>,
    pub(crate) default: Option<DynamicValue>,
    pub(crate) multiple: Option<bool>,
    pub(crate) options: Vec<SelectOptionEntry>,
}

/// Option entry for select field: literal `{ label, value }` or `..spread`
#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum SelectOptionEntry {
    Literal {
        label: DynamicValue,
        value: DynamicValue,
    },
    Spread(Box<syn::Expr>),
}

impl FieldDef {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(Token![..]) {
            input.parse::<Token![..]>()?;
            let expr: syn::Expr = input.parse()?;
            return Ok(FieldDef::Spread(Box::new(expr)));
        }
        let field_type: Ident = input.parse()?;
        let content;
        braced!(content in input);

        match field_type.to_string().as_str() {
            "text" => {
                let mut field = TextFieldDef::default();
                while !content.is_empty() {
                    let key: Ident = content.parse()?;
                    content.parse::<Token![:]>()?;
                    match key.to_string().as_str() {
                        "key" => {
                            field.key = Some(DynamicValue::parse(&content)?);
                        }
                        "text" | "label" => {
                            field.text = Some(DynamicValue::parse(&content)?);
                        }
                        "hint" => {
                            field.hint = Some(DynamicValue::parse(&content)?);
                        }
                        "required" => {
                            let r: syn::LitBool = content.parse()?;
                            field.required = Some(r.value());
                        }
                        "default" => {
                            field.default = Some(DynamicValue::parse(&content)?);
                        }
                        "format" => {
                            field.format = Some(DynamicValue::parse(&content)?);
                        }
                        other => {
                            return Err(Error::new(
                                key.span(),
                                format!("unknown text field property: {}", other),
                            ));
                        }
                    }
                    if content.peek(Token![,]) {
                        content.parse::<Token![,]>()?;
                    }
                }
                Ok(FieldDef::Text(field))
            }
            "select" => {
                let mut field = SelectFieldDef::default();
                while !content.is_empty() {
                    let key: Ident = content.parse()?;
                    content.parse::<Token![:]>()?;
                    match key.to_string().as_str() {
                        "key" => {
                            field.key = Some(DynamicValue::parse(&content)?);
                        }
                        "select" | "label" => {
                            field.select = Some(DynamicValue::parse(&content)?);
                        }
                        "hint" => {
                            field.hint = Some(DynamicValue::parse(&content)?);
                        }
                        "required" => {
                            let r: syn::LitBool = content.parse()?;
                            field.required = Some(r.value());
                        }
                        "default" => {
                            field.default = Some(DynamicValue::parse(&content)?);
                        }
                        "multiple" => {
                            let m: syn::LitBool = content.parse()?;
                            field.multiple = Some(m.value());
                        }
                        "options" => {
                            let options_content;
                            bracketed!(options_content in content);
                            while !options_content.is_empty() {
                                if options_content.peek(Token![..]) {
                                    options_content.parse::<Token![..]>()?;
                                    let expr: syn::Expr = options_content.parse()?;
                                    field
                                        .options
                                        .push(SelectOptionEntry::Spread(Box::new(expr)));
                                } else {
                                    let opt_content;
                                    braced!(opt_content in options_content);
                                    let mut label = DynamicValue::Literal(String::new());
                                    let mut value = DynamicValue::Literal(String::new());
                                    while !opt_content.is_empty() {
                                        let opt_key: Ident = opt_content.parse()?;
                                        opt_content.parse::<Token![:]>()?;
                                        match opt_key.to_string().as_str() {
                                            "label" => {
                                                label = DynamicValue::parse(&opt_content)?;
                                            }
                                            "value" => {
                                                value = DynamicValue::parse(&opt_content)?;
                                            }
                                            _ => {}
                                        }
                                        if opt_content.peek(Token![,]) {
                                            opt_content.parse::<Token![,]>()?;
                                        }
                                    }
                                    field
                                        .options
                                        .push(SelectOptionEntry::Literal { label, value });
                                }
                                if options_content.peek(Token![,]) {
                                    options_content.parse::<Token![,]>()?;
                                }
                            }
                        }
                        other => {
                            return Err(Error::new(
                                key.span(),
                                format!("unknown select field property: {}", other),
                            ));
                        }
                    }
                    if content.peek(Token![,]) {
                        content.parse::<Token![,]>()?;
                    }
                }
                Ok(FieldDef::Select(field))
            }
            other => Err(Error::new(
                field_type.span(),
                format!("unknown field type: {}. Expected 'text' or 'select'", other),
            )),
        }
    }

    pub(crate) fn to_tokens_inner(&self) -> TokenStream2 {
        match self {
            FieldDef::Text(f) => {
                let key = f
                    .key
                    .as_ref()
                    .map(DynamicValue::to_tokens)
                    .unwrap_or_else(|| quote! { "" });
                let text_tokens = if let Some(t) = &f.text {
                    let t_tokens = t.to_tokens();
                    quote! { .text(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#t_tokens)) }
                } else {
                    quote! {}
                };
                let hint_tokens = if let Some(h) = &f.hint {
                    let h_tokens = h.to_tokens();
                    quote! { .hint(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#h_tokens)) }
                } else {
                    quote! {}
                };
                let required_tokens = if let Some(r) = f.required {
                    quote! { .required(#r) }
                } else {
                    quote! {}
                };
                let default_tokens = if let Some(d) = &f.default {
                    let d_tokens = d.to_tokens();
                    quote! { .default(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#d_tokens)) }
                } else {
                    quote! {}
                };
                let format_tokens = if let Some(fmt) = &f.format {
                    let fmt_tokens = fmt.to_tokens();
                    quote! { .format(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#fmt_tokens)) }
                } else {
                    quote! {}
                };
                quote! {
                    ::rust_buildkite::FieldsItem::TextField(
                        ::rust_buildkite::TextField::builder()
                            .key((#key).parse::<::rust_buildkite::TextFieldKey>().expect("invalid key"))
                            #text_tokens
                            #hint_tokens
                            #required_tokens
                            #default_tokens
                            #format_tokens
                            .try_into()
                            .expect("text field construction failed")
                    )
                }
            }
            FieldDef::Select(f) => {
                let key = f
                    .key
                    .as_ref()
                    .map(DynamicValue::to_tokens)
                    .unwrap_or_else(|| quote! { "" });
                let select_tokens = if let Some(s) = &f.select {
                    let s_tokens = s.to_tokens();
                    quote! { .select(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#s_tokens)) }
                } else {
                    quote! {}
                };
                let hint_tokens = if let Some(h) = &f.hint {
                    let h_tokens = h.to_tokens();
                    quote! { .hint(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#h_tokens)) }
                } else {
                    quote! {}
                };
                let required_tokens = if let Some(r) = f.required {
                    quote! { .required(#r) }
                } else {
                    quote! {}
                };
                let default_tokens = if let Some(d) = &f.default {
                    let d_tokens = d.to_tokens();
                    quote! { .default(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#d_tokens).map(::rust_buildkite::SelectFieldDefault::String)) }
                } else {
                    quote! {}
                };
                let multiple_tokens = if let Some(m) = f.multiple {
                    quote! { .multiple(#m) }
                } else {
                    quote! {}
                };
                let option_pushes: Vec<TokenStream2> = f
                    .options
                    .iter()
                    .map(|opt| match opt {
                        SelectOptionEntry::Literal { label, value } => {
                            let l_tokens = label.to_tokens();
                            let v_tokens = value.to_tokens();
                            quote! {
                                __opts.push(
                                    ::rust_buildkite::SelectFieldOption::builder()
                                        .label((#l_tokens).to_string())
                                        .value((#v_tokens).to_string())
                                        .try_into()
                                        .expect("select option construction failed")
                                );
                            }
                        }
                        SelectOptionEntry::Spread(expr) => quote! {
                            __opts.extend(
                                (#expr).into_iter().map(
                                    ::rust_buildkite::macro_support::IntoSelectFieldOption::into_select_field_option
                                )
                            );
                        },
                    })
                    .collect();
                quote! {
                    ::rust_buildkite::FieldsItem::SelectField(
                        ::rust_buildkite::SelectField::builder()
                            .key((#key).parse::<::rust_buildkite::SelectFieldKey>().expect("invalid key"))
                            #select_tokens
                            #hint_tokens
                            #required_tokens
                            #default_tokens
                            #multiple_tokens
                            .options({
                                let mut __opts: ::std::vec::Vec<::rust_buildkite::SelectFieldOption> =
                                    ::std::vec::Vec::new();
                                #(#option_pushes)*
                                __opts
                            })
                            .try_into()
                            .expect("select field construction failed")
                    )
                }
            }
            FieldDef::Spread(_) => {
                unreachable!("FieldDef::Spread is handled by FieldDef::list_tokens")
            }
        }
    }

    pub(crate) fn list_tokens(fields: &[FieldDef]) -> TokenStream2 {
        if fields.is_empty() {
            return quote! {};
        }
        let pushes: Vec<TokenStream2> = fields
            .iter()
            .map(|f| match f {
                FieldDef::Spread(expr) => quote! {
                    __fields.extend(#expr);
                },
                other => {
                    let item = other.to_tokens_inner();
                    quote! {
                        __fields.push(#item);
                    }
                }
            })
            .collect();
        quote! {
            .fields({
                let mut __fields: ::std::vec::Vec<::rust_buildkite::FieldsItem> =
                    ::std::vec::Vec::new();
                #(#pushes)*
                if __fields.is_empty() {
                    None
                } else {
                    Some(::rust_buildkite::Fields(__fields))
                }
            })
        }
    }
}
