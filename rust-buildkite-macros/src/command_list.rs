//! Control flow in a command array is evaluated by the pipeline generator.
//! Static validation still sees the commands in every branch.
use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::{Result, Token, braced, parse::ParseStream};

use crate::cmd::{BazelCodegenConfig, CommandSource, CommandValue};

#[derive(Default)]
pub(crate) struct CommandList(Vec<Entry>);

enum Entry {
    Command(Box<CommandValue>),
    If {
        cond: Box<syn::Expr>,
        yes: CommandList,
        no: CommandList,
    },
    For {
        pat: Box<syn::Pat>,
        iter: Box<syn::Expr>,
        body: CommandList,
    },
}

impl CommandList {
    pub(crate) fn single(cmd: CommandValue) -> Self {
        Self(vec![Entry::Command(Box::new(cmd))])
    }

    pub(crate) fn push(&mut self, cmd: CommandValue) {
        self.0.push(Entry::Command(Box::new(cmd)));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn parse_entries(
        &mut self,
        input: ParseStream,
        parse_command: &impl Fn(ParseStream) -> Result<CommandValue>,
    ) -> Result<()> {
        while !input.is_empty() {
            if input.peek(Token![if]) {
                self.0.push(Self::parse_if(input, parse_command)?);
            } else if input.peek(Token![for]) {
                input.parse::<Token![for]>()?;
                let pat = Box::new(syn::Pat::parse_multi_with_leading_vert(input)?);
                input.parse::<Token![in]>()?;
                let iter = Box::new(syn::Expr::parse_without_eager_brace(input)?);
                let body = Self::parse_body(input, parse_command)?;
                self.0.push(Entry::For { pat, iter, body });
            } else {
                self.push(parse_command(input)?);
            }
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(())
    }

    fn parse_body(
        input: ParseStream,
        parse_command: &impl Fn(ParseStream) -> Result<CommandValue>,
    ) -> Result<Self> {
        let content;
        braced!(content in input);
        let mut body = Self::default();
        body.parse_entries(&content, parse_command)?;
        Ok(body)
    }

    fn parse_if(
        input: ParseStream,
        parse_command: &impl Fn(ParseStream) -> Result<CommandValue>,
    ) -> Result<Entry> {
        input.parse::<Token![if]>()?;
        let cond = Box::new(syn::Expr::parse_without_eager_brace(input)?);
        let yes = Self::parse_body(input, parse_command)?;
        let no = if input.peek(Token![else]) {
            input.parse::<Token![else]>()?;
            if input.peek(Token![if]) {
                Self(vec![Self::parse_if(input, parse_command)?])
            } else {
                Self::parse_body(input, parse_command)?
            }
        } else {
            Self::default()
        };
        Ok(Entry::If { cond, yes, no })
    }

    pub(crate) fn leaves(&self) -> Vec<&CommandValue> {
        let mut out = Vec::new();
        self.collect_leaves(&mut out);
        out
    }

    fn collect_leaves<'a>(&'a self, out: &mut Vec<&'a CommandValue>) {
        for entry in &self.0 {
            match entry {
                Entry::Command(cmd) => out.push(cmd),
                Entry::If { yes, no, .. } => {
                    yes.collect_leaves(out);
                    no.collect_leaves(out);
                }
                Entry::For { body, .. } => body.collect_leaves(out),
            }
        }
    }

    // A loop can execute a single Bazel command more than once. Never default
    // to reusing one Buildkite job ID across multiple Bazel invocations.
    #[cfg(feature = "bazel")]
    fn max_bazel_calls(&self) -> usize {
        self.0
            .iter()
            .map(|entry| match entry {
                Entry::Command(cmd) => usize::from(cmd.is_bazel()),
                Entry::If { yes, no, .. } => yes.max_bazel_calls().max(no.max_bazel_calls()),
                Entry::For { body, .. } => {
                    if body.max_bazel_calls() > 0 {
                        2
                    } else {
                        0
                    }
                }
            })
            .sum()
    }

    pub(crate) fn tokens(&self, config: BazelCodegenConfig) -> TokenStream {
        #[cfg(feature = "bazel")]
        let config = BazelCodegenConfig {
            use_buildkite_job_invocation_id: config.use_buildkite_job_invocation_id
                && self.max_bazel_calls() <= 1,
            ..config
        };
        if let [Entry::Command(cmd)] = self.0.as_slice()
            && !matches!(cmd.0, CommandSource::Spread(..))
        {
            let value = cmd.tokens(quote!(0), config);
            return quote! { .command(Some(::rust_buildkite::CommandStepCommand::String(#value))) };
        }
        let list = syn::Ident::new("__cmds", Span::mixed_site());
        let emit = self.emit(&list, config);
        quote! {
            .commands(Some(::rust_buildkite::CommandStepCommand::Array({
                let mut #list = ::std::vec::Vec::<::std::string::String>::new();
                #emit
                #list
            })))
        }
    }

    fn emit(&self, list: &syn::Ident, config: BazelCodegenConfig) -> TokenStream {
        self.0.iter().map(|entry| match entry {
            Entry::Command(cmd) => {
                if let CommandSource::Spread(expr, _) = &cmd.0 {
                    return quote! { #list.extend((#expr).into_iter().map(|__c| __c.to_string())); };
                }
                let value = cmd.tokens(quote!(#list.len()), config);
                quote! { #list.push(#value); }
            }
            Entry::If { cond, yes, no } => {
                let yes = yes.emit(list, config);
                let no = no.emit(list, config);
                quote! { if #cond { #yes } else { #no } }
            }
            Entry::For { pat, iter, body } => {
                let body = body.emit(list, config);
                quote! { for #pat in #iter { #body } }
            }
        }).collect()
    }
}

impl CommandValue {
    fn tokens(&self, _position: TokenStream, _config: BazelCodegenConfig) -> TokenStream {
        #[cfg(feature = "bazel")]
        if self.is_bazel() {
            return self.to_bazel_tokens_with_validation(_position, _config);
        }
        self.to_shell_tokens_with_validation()
    }
}

#[cfg(test)]
mod tests {
    use crate::step_def::StepDef;

    #[test]
    fn static_validation_sees_commands_even_in_unselected_branches() {
        let step: StepDef = syn::parse_quote! {
            command { commands: [
                if false { cmd!("echo one") } else {
                    for _ in 0..0 { cmd!("cargo test") }
                }
            ] }
        };
        let StepDef::Command(cmd) = step else {
            panic!("expected command")
        };
        let names: Vec<_> = cmd
            .get_command_names()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, ["echo", "cargo"]);
    }
}
