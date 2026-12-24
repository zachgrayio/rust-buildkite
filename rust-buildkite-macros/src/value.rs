use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{
    Error, Ident, LitStr, Result, Token, braced, bracketed,
    parse::{ParseStream, discouraged::Speculative},
};

use crate::cmd::BazelCodegenConfig;
use crate::env::strip_raw_ident;
use crate::step_def::StepDef;
use crate::steps::CommandStepDef;

/// Represents a nested value that can be a literal, object, or array.
/// Used for parsing complex fields like retry, plugins, build, etc.
#[derive(Clone)]
pub(crate) enum NestedValue {
    String(String),
    Int(i64),
    Bool(bool),
    Object(Vec<(String, NestedValue)>),
    Array(Vec<NestedValue>),
}

/// Grammar shared by every "arbitrary nested value" type in this DSL -> NestedValue (fully
/// generic values used for env, retry, build, etc.) and PluginConfigValue (the same
/// grammar, plus one extra production for embedded Buildkite steps; see its doc comment).
pub(crate) trait ValueGrammar: Sized {
    fn from_string(s: String) -> Self;
    fn from_int(i: i64) -> Self;
    fn from_bool(b: bool) -> Self;
    fn from_object(pairs: Vec<(String, Self)>) -> Self;
    fn from_array(items: Vec<Self>) -> Self;
    fn try_parse_extension(input: ParseStream) -> Result<Option<Self>> {
        let _ = input;
        Ok(None)
    }
}

pub(crate) fn parse_value<T: ValueGrammar>(input: ParseStream) -> Result<T> {
    if let Some(value) = T::try_parse_extension(input)? {
        return Ok(value);
    }
    if input.peek(syn::token::Brace) {
        let content;
        braced!(content in input);
        let mut pairs = Vec::new();
        while !content.is_empty() {
            let key = if content.peek(LitStr) {
                let lit: LitStr = content.parse()?;
                lit.value()
            } else {
                let ident: Ident = content.parse()?;
                // Strip r# prefix for raw identifiers (e.g., r#if -> if)
                strip_raw_ident(&ident.to_string()).to_string()
            };
            content.parse::<Token![:]>()?;
            let value = parse_value::<T>(&content)?;
            pairs.push((key, value));
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }
        Ok(T::from_object(pairs))
    } else if input.peek(syn::token::Bracket) {
        let content;
        bracketed!(content in input);
        let mut items = Vec::new();
        while !content.is_empty() {
            items.push(parse_value::<T>(&content)?);
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }
        Ok(T::from_array(items))
    } else if input.peek(LitStr) {
        let lit: LitStr = input.parse()?;
        Ok(T::from_string(lit.value()))
    } else if input.peek(syn::LitInt) {
        let lit: syn::LitInt = input.parse()?;
        Ok(T::from_int(lit.base10_parse()?))
    } else if input.peek(syn::LitBool) {
        let lit: syn::LitBool = input.parse()?;
        Ok(T::from_bool(lit.value()))
    } else if input.peek(Ident) {
        let ident: Ident = input.parse()?;
        match ident.to_string().as_str() {
            "true" => Ok(T::from_bool(true)),
            "false" => Ok(T::from_bool(false)),
            other => Ok(T::from_string(other.to_string())),
        }
    } else {
        Err(Error::new(
            input.span(),
            "expected value (string, number, bool, object, or array)",
        ))
    }
}

impl ValueGrammar for NestedValue {
    fn from_string(s: String) -> Self {
        NestedValue::String(s)
    }
    fn from_int(i: i64) -> Self {
        NestedValue::Int(i)
    }
    fn from_bool(b: bool) -> Self {
        NestedValue::Bool(b)
    }
    fn from_object(pairs: Vec<(String, Self)>) -> Self {
        NestedValue::Object(pairs)
    }
    fn from_array(items: Vec<Self>) -> Self {
        NestedValue::Array(items)
    }
}

impl NestedValue {
    /// Parse a nested value from a ParseStream
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        parse_value(input)
    }

    /// Convert to a serde_json::Value TokenStream
    pub(crate) fn to_json_tokens(&self) -> TokenStream2 {
        match self {
            NestedValue::String(s) => {
                quote! { ::rust_buildkite::serde_json::Value::String(#s.to_string()) }
            }
            NestedValue::Int(i) => {
                quote! { ::rust_buildkite::serde_json::Value::Number(::rust_buildkite::serde_json::Number::from(#i)) }
            }
            NestedValue::Bool(b) => {
                quote! { ::rust_buildkite::serde_json::Value::Bool(#b) }
            }
            NestedValue::Object(pairs) => {
                let inserts: Vec<TokenStream2> = pairs
                    .iter()
                    .map(|(k, v)| {
                        let value_tokens = v.to_json_tokens();
                        quote! { __obj.insert(#k.to_string(), #value_tokens); }
                    })
                    .collect();
                quote! {
                    {
                        let mut __obj = ::rust_buildkite::serde_json::Map::new();
                        #(#inserts)*
                        ::rust_buildkite::serde_json::Value::Object(__obj)
                    }
                }
            }
            NestedValue::Array(items) => {
                let item_tokens: Vec<TokenStream2> =
                    items.iter().map(|v| v.to_json_tokens()).collect();
                quote! {
                    ::rust_buildkite::serde_json::Value::Array(vec![#(#item_tokens),*])
                }
            }
        }
    }
}

pub(crate) enum PluginConfigValue {
    String(String),
    Int(i64),
    Bool(bool),
    Object(Vec<(String, PluginConfigValue)>),
    Array(Vec<PluginConfigValue>),
    Step(Box<CommandStepDef>),
    Spread(Box<syn::Expr>),
}

impl ValueGrammar for PluginConfigValue {
    fn from_string(s: String) -> Self {
        PluginConfigValue::String(s)
    }
    fn from_int(i: i64) -> Self {
        PluginConfigValue::Int(i)
    }
    fn from_bool(b: bool) -> Self {
        PluginConfigValue::Bool(b)
    }
    fn from_object(pairs: Vec<(String, Self)>) -> Self {
        PluginConfigValue::Object(pairs)
    }
    fn from_array(items: Vec<Self>) -> Self {
        PluginConfigValue::Array(items)
    }

    /// Tries to parse a non-empty { ... } as an embedded `CommandStepDef`.
    /// If it does not fully match a command step, the input is left untouched and
    /// parsed as a regular plugin config object.
    fn try_parse_extension(input: ParseStream) -> Result<Option<Self>> {
        if !input.peek(syn::token::Brace) {
            return Ok(None);
        }
        let is_non_empty = {
            let fork = input.fork();
            let content;
            braced!(content in fork);
            !content.is_empty()
        };
        if !is_non_empty {
            return Ok(None);
        }
        let fork = input.fork();
        match StepDef::parse_command_object_literal(&fork, &[]) {
            Ok(StepDef::Command(cmd_step_def)) if !cmd_step_def.commands.is_empty() => {
                input.advance_to(&fork);
                Ok(Some(PluginConfigValue::Step(Box::new(cmd_step_def))))
            }
            Ok(_) | Err(_) => Ok(None),
        }
    }
}

impl PluginConfigValue {
    /// Parses a plugin config value using the shared value grammar.
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        parse_value(input)
    }

    /// Parses a plugin list item: either `..expr` (spread) or a regular plugin config value.
    pub(crate) fn parse_list_item(input: ParseStream) -> Result<Self> {
        if input.peek(Token![..]) {
            input.parse::<Token![..]>()?;
            let expr: syn::Expr = input.parse()?;
            Ok(PluginConfigValue::Spread(Box::new(expr)))
        } else {
            Self::parse(input)
        }
    }

    /// Emits statements pushing this plugin (or extending from a spread) into `__plugins_array`.
    pub(crate) fn to_push_tokens(
        &self,
        default_plugins: &[PluginConfigValue],
        #[cfg_attr(not(feature = "bazel"), allow(unused_variables))]
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        match self {
            PluginConfigValue::Spread(expr) => quote! {
                __plugins_array.extend(
                    (#expr).into_iter().map(|__p| {
                        ::rust_buildkite::serde_json::to_value(__p).expect("invalid plugin")
                    })
                );
            },
            other => {
                let val = other.to_json_tokens(default_plugins, bazel_config);
                quote! { __plugins_array.push(#val); }
            }
        }
    }

    /// Converts the plugin config value to JSON tokens.
    pub(crate) fn to_json_tokens(
        &self,
        default_plugins: &[PluginConfigValue],
        #[cfg_attr(not(feature = "bazel"), allow(unused_variables))]
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        match self {
            PluginConfigValue::String(s) => {
                quote! { ::rust_buildkite::serde_json::Value::String(#s.to_string()) }
            }
            PluginConfigValue::Int(i) => {
                quote! { ::rust_buildkite::serde_json::Value::Number(::rust_buildkite::serde_json::Number::from(#i)) }
            }
            PluginConfigValue::Bool(b) => {
                quote! { ::rust_buildkite::serde_json::Value::Bool(#b) }
            }
            PluginConfigValue::Object(pairs) => {
                let inserts: Vec<TokenStream2> = pairs
                    .iter()
                    .map(|(k, v)| {
                        let value_tokens = v.to_json_tokens(default_plugins, bazel_config);
                        quote! { __obj.insert(#k.to_string(), #value_tokens); }
                    })
                    .collect();
                quote! {
                    {
                        let mut __obj = ::rust_buildkite::serde_json::Map::new();
                        #(#inserts)*
                        ::rust_buildkite::serde_json::Value::Object(__obj)
                    }
                }
            }
            PluginConfigValue::Array(items) => {
                let item_tokens: Vec<TokenStream2> = items
                    .iter()
                    .map(|v| v.to_json_tokens(default_plugins, bazel_config))
                    .collect();
                quote! {
                    ::rust_buildkite::serde_json::Value::Array(vec![#(#item_tokens),*])
                }
            }
            PluginConfigValue::Step(step) => {
                step.to_embedded_json_tokens(default_plugins, bazel_config)
            }
            PluginConfigValue::Spread(_) => {
                unreachable!("PluginConfigValue::Spread is only valid as a plugin list item")
            }
        }
    }
}

#[derive(Clone)]
pub(crate) enum DynamicValue {
    Literal(String),
    Comptime(syn::Expr),
    Runtime(syn::Expr),
}

impl DynamicValue {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(LitStr) {
            let lit: LitStr = input.parse()?;
            Ok(DynamicValue::Literal(lit.value()))
        } else {
            let expr: syn::Expr = input.parse()?;
            Ok(Self::from_expr(expr))
        }
    }

    pub(crate) fn from_expr(expr: syn::Expr) -> Self {
        if let syn::Expr::Macro(ref mac) = expr {
            let macro_name = mac.mac.path.segments.last().map(|s| s.ident.to_string());
            match macro_name.as_deref() {
                Some("comptime") => DynamicValue::Comptime(expr),
                Some("runtime") => DynamicValue::Runtime(expr),
                Some("comptime_shell") => {
                    if let Ok(cmd) = syn::parse2::<LitStr>(mac.mac.tokens.clone()) {
                        match std::process::Command::new("sh")
                            .arg("-c")
                            .arg(cmd.value())
                            .output()
                        {
                            Ok(out) if out.status.success() => {
                                let stdout =
                                    String::from_utf8_lossy(&out.stdout).trim().to_string();
                                DynamicValue::Literal(stdout)
                            }
                            Ok(out) => {
                                let stderr = String::from_utf8_lossy(&out.stderr);
                                let code = out.status.code().unwrap_or(-1);
                                panic!("comptime_shell command failed (exit {}): {}", code, stderr);
                            }
                            Err(e) => {
                                panic!("comptime_shell failed to run command: {}", e);
                            }
                        }
                    } else {
                        panic!("comptime_shell! requires a string literal argument");
                    }
                }
                _ => DynamicValue::Runtime(expr),
            }
        } else {
            DynamicValue::Runtime(expr)
        }
    }

    #[cfg(feature = "bazel")]
    pub(crate) fn is_dynamic(&self) -> bool {
        !matches!(self, DynamicValue::Literal(_))
    }

    #[cfg(feature = "bazel")]
    pub(crate) fn as_literal(&self) -> Option<&str> {
        match self {
            DynamicValue::Literal(s) => Some(s),
            _ => None,
        }
    }

    pub(crate) fn to_tokens(&self) -> TokenStream2 {
        match self {
            DynamicValue::Literal(s) => quote! { #s },
            DynamicValue::Comptime(expr) | DynamicValue::Runtime(expr) => {
                if let syn::Expr::Macro(mac) = expr {
                    let macro_name = mac.mac.path.segments.last().map(|s| s.ident.to_string());
                    match macro_name.as_deref() {
                        Some("runtime") | Some("comptime") => {
                            let inner = &mac.mac.tokens;
                            quote! { #inner }
                        }
                        _ => quote! { #expr },
                    }
                } else {
                    quote! { #expr }
                }
            }
        }
    }

    #[cfg(feature = "bazel")]
    pub(crate) fn to_tokens_with_target_validation(
        &self,
        var_name: &str,
    ) -> (TokenStream2, TokenStream2) {
        let var_ident = syn::Ident::new(var_name, proc_macro2::Span::call_site());
        let inner = self.to_tokens();
        let validation = quote! {
            let #var_ident = {
                let __val: String = (#inner).to_string();
                ::rust_buildkite::validation::validate_targets(&__val);
                __val
            };
        };
        let usage = quote! { #var_ident };
        (validation, usage)
    }

    #[cfg(feature = "bazel")]
    pub(crate) fn to_tokens_with_flags_validation(
        &self,
        verb: &str,
        var_name: &str,
    ) -> (TokenStream2, TokenStream2) {
        let var_ident = syn::Ident::new(var_name, proc_macro2::Span::call_site());
        let inner = self.to_tokens();
        let validation = quote! {
            let #var_ident = {
                let __val: String = (#inner).to_string();
                ::rust_buildkite::validation::validate_flags_str(#verb, &__val);
                __val
            };
        };
        let usage = quote! { #var_ident };
        (validation, usage)
    }
}

/// Key value that can be literal (validated) or runtime (not validated).
#[derive(Clone)]
pub(crate) enum KeyValue {
    Literal(String, proc_macro2::Span),
    Runtime(Box<syn::Expr>),
}

impl KeyValue {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        let span = input.span();
        if input.peek(LitStr) {
            let lit: LitStr = input.parse()?;
            Ok(KeyValue::Literal(lit.value(), lit.span()))
        } else {
            let expr: syn::Expr = input.parse()?;
            if let syn::Expr::Macro(ref mac) = expr {
                let macro_name = mac.mac.path.segments.last().map(|s| s.ident.to_string());
                if macro_name.as_deref() == Some("runtime") {
                    return Ok(KeyValue::Runtime(Box::new(expr)));
                }
            }
            Err(syn::Error::new(
                span,
                "key must be a string literal or runtime!(expr)",
            ))
        }
    }

    pub(crate) fn as_literal(&self) -> Option<(&str, proc_macro2::Span)> {
        match self {
            KeyValue::Literal(s, span) => Some((s, *span)),
            KeyValue::Runtime(_) => None,
        }
    }

    pub(crate) fn to_tokens(&self) -> TokenStream2 {
        match self {
            KeyValue::Literal(s, _) => quote! { #s.to_string() },
            KeyValue::Runtime(expr) => {
                if let syn::Expr::Macro(mac) = expr.as_ref() {
                    let inner = &mac.mac.tokens;
                    quote! { #inner.to_string() }
                } else {
                    quote! { #expr.to_string() }
                }
            }
        }
    }
}

/// `if_changed` accepts a glob, a list of globs, or an include/exclude object. The Buildkite
/// schema and SDK already model the attribute; only the DSL has to build the value.
#[derive(Clone)]
pub(crate) enum IfChangedValue {
    Globs(Vec<String>),
    Rules {
        // Generator-side guard, not a field in the uploaded Buildkite schema.
        when: Option<Box<syn::Expr>>,
        include: Vec<String>,
        exclude: Vec<String>,
    },
}

impl IfChangedValue {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(syn::token::Bracket) {
            let content;
            bracketed!(content in input);
            return Ok(Self::Globs(glob_items(&content)?));
        }
        if input.peek(syn::token::Brace) {
            let content;
            braced!(content in input);
            let mut when = None;
            let mut include = None;
            let mut exclude = Vec::new();
            while !content.is_empty() {
                let key: Ident = content.parse()?;
                content.parse::<Token![:]>()?;
                match key.to_string().as_str() {
                    "when" => {
                        if when.is_some() {
                            return Err(Error::new(
                                key.span(),
                                "duplicate if_changed guard `when`",
                            ));
                        }
                        when = Some(content.parse()?);
                    }
                    "include" => include = Some(glob_list(&content)?),
                    "exclude" => exclude = glob_list(&content)?,
                    other => {
                        return Err(Error::new(
                            key.span(),
                            format!(
                                "unknown if_changed field `{other}`; expected `include`, `exclude` or `when`"
                            ),
                        ));
                    }
                }
                if content.peek(Token![,]) {
                    content.parse::<Token![,]>()?;
                }
            }
            let Some(include) = include else {
                return Err(Error::new(
                    content.span(),
                    "if_changed needs an `include` pattern",
                ));
            };
            return Ok(Self::Rules {
                when,
                include,
                exclude,
            });
        }
        Ok(Self::Globs(glob_list(input)?))
    }
}

/// A string literal or a bracketed list of them.
pub(crate) fn glob_list(input: ParseStream) -> Result<Vec<String>> {
    if input.peek(syn::token::Bracket) {
        let content;
        bracketed!(content in input);
        return glob_items(&content);
    }
    let lit: LitStr = input.parse()?;
    Ok(vec![lit.value()])
}

/// The already-unwrapped contents of a pattern list.
pub(crate) fn glob_items(input: ParseStream) -> Result<Vec<String>> {
    let mut values = Vec::new();
    while !input.is_empty() {
        let lit: LitStr = input.parse()?;
        values.push(lit.value());
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }
    }
    Ok(values)
}

pub(crate) fn if_changed_tokens(value: &Option<IfChangedValue>) -> TokenStream2 {
    let Some(value) = value else {
        return quote! {};
    };
    let tokens = match value {
        IfChangedValue::Globs(globs) => {
            quote! { ::rust_buildkite::IfChanged::Array(vec![ #( #globs.to_string() ),* ]) }
        }
        IfChangedValue::Rules {
            when,
            include,
            exclude,
        } => {
            let include_tokens = quote! { ::rust_buildkite::IfChangedObjectInclude::Array(vec![ #( #include.to_string() ),* ]) };
            let exclude_tokens = if exclude.is_empty() {
                quote! { None }
            } else {
                quote! { Some(::rust_buildkite::IfChangedObjectExclude::Array(vec![ #( #exclude.to_string() ),* ])) }
            };
            let rule = quote! { ::rust_buildkite::IfChanged::Object { include: #include_tokens, exclude: #exclude_tokens } };
            if let Some(guard) = when {
                return quote! { .if_changed(if #guard { Some(#rule) } else { None }) };
            }
            rule
        }
    };
    quote! { .if_changed(Some(#tokens)) }
}
