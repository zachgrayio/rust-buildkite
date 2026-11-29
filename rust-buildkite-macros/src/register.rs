use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::spanned::Spanned;
use syn::{
    Error, Ident, LitStr, Result, Token,
    parse::{Parse, ParseStream},
};

pub(crate) fn snake_to_pascal(s: &str) -> String {
    s.split('_')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().chain(c).collect(),
                None => String::new(),
            }
        })
        .collect()
}

pub(crate) fn snake_to_title(s: &str) -> String {
    s.split('_')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().chain(c).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) struct PipelineDefAttr {
    pub(crate) id: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) branch: Option<TokenStream2>,
    pub(crate) cron: Option<String>,
}

impl Parse for PipelineDefAttr {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut id = None;
        let mut name = None;
        let mut branch = None;
        let mut cron = None;

        while !input.is_empty() {
            let key: Ident = input.parse()?;
            input.parse::<Token![=]>()?;

            match key.to_string().as_str() {
                "id" => {
                    let lit: LitStr = input.parse()?;
                    id = Some(lit.value());
                }
                "name" => {
                    let lit: LitStr = input.parse()?;
                    name = Some(lit.value());
                }
                "branch" => {
                    let tokens: TokenStream2 = if input.peek(Ident) {
                        let variant: Ident = input.parse()?;
                        let variant_str = variant.to_string();
                        if input.peek(syn::token::Paren) {
                            let content;
                            syn::parenthesized!(content in input);
                            let arg: TokenStream2 = content.parse()?;
                            quote! { ::rust_buildkite::BranchPattern::#variant(#arg) }
                        } else {
                            return Err(Error::new(
                                variant.span(),
                                format!("BranchPattern::{} requires arguments", variant_str),
                            ));
                        }
                    } else {
                        return Err(Error::new(input.span(), "expected BranchPattern variant"));
                    };
                    branch = Some(tokens);
                }
                "cron" => {
                    let lit: LitStr = input.parse()?;
                    cron = Some(lit.value());
                }
                other => {
                    return Err(Error::new(
                        key.span(),
                        format!("unknown attribute: {}", other),
                    ));
                }
            }

            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }

        Ok(PipelineDefAttr {
            id,
            name,
            branch,
            cron,
        })
    }
}

pub(crate) fn expand_register(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = match syn::parse::<PipelineDefAttr>(attr) {
        Ok(a) => a,
        Err(e) => return e.to_compile_error().into(),
    };

    let func = match syn::parse::<syn::ItemFn>(item) {
        Ok(f) => f,
        Err(e) => return e.to_compile_error().into(),
    };

    let fn_name = &func.sig.ident;
    let fn_name_str = fn_name.to_string();
    let id = attr.id.unwrap_or_else(|| snake_to_pascal(&fn_name_str));
    let name = attr.name.unwrap_or_else(|| snake_to_title(&fn_name_str));

    let branch_tokens = match &attr.branch {
        Some(b) => quote! { Some(#b) },
        None => quote! { None },
    };

    let cron_tokens = match &attr.cron {
        Some(c) => quote! { Some(#c) },
        None => quote! { None },
    };

    let output = quote! {
        #func

        ::rust_buildkite::inventory::submit! {
            ::rust_buildkite::PipelineRegistration {
                id: #id,
                name: #name,
                generate: #fn_name,
                branch: #branch_tokens,
                cron: #cron_tokens,
            }
        }
    };

    output.into()
}

/// Declares a typed, value-returning pipeline builder function and emits a sibling
/// `<fn_name>_DEFINITION: rust_buildkite::PipelineDef<R>` constant for catalog registration.
pub(crate) fn expand_define_pipeline(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = match syn::parse::<PipelineDefAttr>(attr) {
        Ok(a) => a,
        Err(e) => return e.to_compile_error().into(),
    };

    let func = match syn::parse::<syn::ItemFn>(item) {
        Ok(f) => f,
        Err(e) => return e.to_compile_error().into(),
    };

    if let Some(asyncness) = &func.sig.asyncness {
        return Error::new(
            asyncness.span,
            "#[define_pipeline] functions cannot be async",
        )
        .to_compile_error()
        .into();
    }
    if let syn::Safety::Unsafe(unsafety) = &func.sig.safety {
        return Error::new(
            unsafety.span,
            "#[define_pipeline] functions cannot be unsafe",
        )
        .to_compile_error()
        .into();
    }
    if let Some(abi) = &func.sig.abi {
        return Error::new(
            abi.extern_token.span,
            "#[define_pipeline] functions cannot be extern",
        )
        .to_compile_error()
        .into();
    }
    if !func.sig.generics.params.is_empty() {
        return Error::new(
            func.sig.generics.span(),
            "#[define_pipeline] functions cannot be generic",
        )
        .to_compile_error()
        .into();
    }
    if !func.sig.inputs.is_empty() {
        return Error::new(
            func.sig.inputs.span(),
            "#[define_pipeline] functions must take no arguments",
        )
        .to_compile_error()
        .into();
    }
    let return_type = match &func.sig.output {
        syn::ReturnType::Type(_, ty) => ty,
        syn::ReturnType::Default => {
            return Error::new(
                func.sig.ident.span(),
                "#[define_pipeline] functions must return a pipeline value or Result (not `()`)",
            )
            .to_compile_error()
            .into();
        }
    };

    let fn_name = &func.sig.ident;
    let fn_name_str = fn_name.to_string();
    let def_ident = Ident::new(&format!("{fn_name_str}_DEFINITION"), fn_name.span());
    let id = attr.id.unwrap_or_else(|| snake_to_pascal(&fn_name_str));
    let name = attr.name.unwrap_or_else(|| snake_to_title(&fn_name_str));

    let branch_tokens = match &attr.branch {
        Some(b) => quote! { Some(#b) },
        None => quote! { None },
    };

    let cron_tokens = match &attr.cron {
        Some(c) => quote! { Some(#c) },
        None => quote! { None },
    };

    let output = quote! {
        #func

        #[allow(non_upper_case_globals)]
        pub const #def_ident: ::rust_buildkite::PipelineDef<#return_type> =
            ::rust_buildkite::PipelineDef {
                id: #id,
                name: #name,
                branch: #branch_tokens,
                cron: #cron_tokens,
                build: #fn_name,
            };
    };

    output.into()
}
