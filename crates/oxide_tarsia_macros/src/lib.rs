//! Procedural macro `#[tarsia_fn]` per esporre funzioni Rust a Tarsia con
//! schema tipizzato, trampolino `Value -> Rust -> Value`, `rust_source` e capability.

use proc_macro::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream, TokenTree};
use std::str::FromStr;

/// Espone una funzione Rust come binding richiamabile da Tarsia.
///
/// Esempi:
/// ```ignore
/// #[tarsia_fn]
/// pub fn circle_area(radius: f32) -> f32 { std::f32::consts::PI * radius * radius }
///
/// #[tarsia_fn(name = "cvar.get", capability = "gameplay")]
/// pub fn read_gameplay_cvar(name: String) -> f32 { ... }
/// ```
///
/// Genera accanto alla funzione originale:
/// - `<fn>_tarsia_schema() -> oxide_tarsia::types::FnSchema`
/// - `<fn>_tarsia_call(args: &[oxide_tarsia::vm::Value]) -> oxide_tarsia::vm::Value`
/// - `<FN_UPPER>_TARSIA: oxide_tarsia::vm::TarsiaFnBinding`
#[proc_macro_attribute]
pub fn tarsia_fn(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attrs = parse_attr_args(attr);
    let tokens: Vec<TokenTree> = item.clone().into_iter().collect();

    let Some(parsed) = parse_fn_sig(&tokens) else {
        return compile_error(
            Span::call_site(),
            "#[tarsia_fn] può essere applicata solo a una `fn` con parametri semplici (es. `fn foo(x: f32) -> f32`)",
        );
    };

    let export_name = attrs.name.unwrap_or_else(|| parsed.name.clone());
    let doc_str = attrs.doc.or(parsed.doc.clone()).unwrap_or_default();
    let cap_variant = match attrs.capability.as_deref() {
        Some("mod_safe") | Some("mod") => "ModSafe",
        Some("dev") => "Dev",
        _ => "Gameplay",
    };

    let fn_ident = &parsed.name;
    let schema_fn_ident = format!("{fn_ident}_tarsia_schema");
    let call_fn_ident = format!("{fn_ident}_tarsia_call");
    let const_ident = format!("{}_TARSIA", fn_ident.to_ascii_uppercase());

    let mut params_schema_code = String::new();
    let mut arg_extract_code = String::new();
    let mut call_args_code = String::new();

    for (idx, (pname, pty)) in parsed.params.iter().enumerate() {
        let tarsia_ty = map_rust_type_to_tarsia(pty);
        params_schema_code.push_str(&format!(
            "::oxide_tarsia::types::FnParamSchema {{ name: {pname:?}.into(), ty: {tarsia_ty} }},"
        ));
        let extractor = extract_rust_arg(pty, idx);
        arg_extract_code.push_str(&format!("let _arg_{idx} = {extractor};\n"));
        if idx > 0 {
            call_args_code.push_str(", ");
        }
        call_args_code.push_str(&format!("_arg_{idx}"));
    }

    let ret_ty_code = parsed
        .ret
        .as_deref()
        .map(map_rust_type_to_tarsia)
        .unwrap_or_else(|| "::oxide_tarsia::types::Type::Void".to_string());

    let doc_expr = if doc_str.is_empty() {
        "None".to_string()
    } else {
        format!("Some({doc_str:?}.to_string())")
    };

    let wrap_ret_code = match parsed.ret.as_deref() {
        None => format!("{fn_ident}({call_args_code}); ::oxide_tarsia::vm::Value::Void"),
        Some(rty) => wrap_rust_ret(&format!("{fn_ident}({call_args_code})"), rty),
    };

    let generated = format!(
        r#"
        #[allow(dead_code)]
        {vis} fn {schema_fn_ident}() -> ::oxide_tarsia::types::FnSchema {{
            ::oxide_tarsia::types::FnSchema {{
                name: {export_name:?}.to_string(),
                params: vec![{params_schema_code}],
                ret: {ret_ty_code},
                is_task: false,
                doc: {doc_expr},
                rust_source: Some(::oxide_tarsia::types::RustLocation {{
                    file: file!().to_string(),
                    line: line!(),
                }}),
            }}
        }}

        #[allow(dead_code)]
        {vis} fn {call_fn_ident}(args: &[::oxide_tarsia::vm::Value]) -> ::oxide_tarsia::vm::Value {{
            {arg_extract_code}
            {wrap_ret_code}
        }}

        #[allow(dead_code)]
        {vis} const {const_ident}: ::oxide_tarsia::vm::TarsiaFnBinding = ::oxide_tarsia::vm::TarsiaFnBinding {{
            name: {export_name:?},
            capability: ::oxide_tarsia::vm::TarsiaCapability::{cap_variant},
            schema: {schema_fn_ident},
            call: {call_fn_ident},
        }};
        "#,
        vis = parsed.vis,
    );

    let mut out = item;
    if let Ok(extra) = TokenStream::from_str(&generated) {
        out.extend(extra);
    } else {
        return compile_error(Span::call_site(), "Errore interno nella generazione di #[tarsia_fn]");
    }
    out
}

#[derive(Default)]
struct AttrArgs {
    name: Option<String>,
    doc: Option<String>,
    capability: Option<String>,
}

fn parse_attr_args(attr: TokenStream) -> AttrArgs {
    let mut out = AttrArgs::default();
    let list: Vec<TokenTree> = attr.into_iter().collect();
    let mut i = 0;
    while i < list.len() {
        if let TokenTree::Ident(key) = &list[i] {
            let k = key.to_string();
            if i + 2 < list.len() {
                if let (TokenTree::Punct(eq), TokenTree::Literal(val)) = (&list[i + 1], &list[i + 2]) {
                    if eq.as_char() == '=' {
                        let s = unquote_lit(&val.to_string());
                        match k.as_str() {
                            "name" => out.name = Some(s),
                            "doc" => out.doc = Some(s),
                            "capability" => out.capability = Some(s),
                            _ => {}
                        }
                        i += 3;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out
}

struct ParsedFn {
    vis: String,
    name: String,
    params: Vec<(String, String)>,
    ret: Option<String>,
    doc: Option<String>,
}

fn parse_fn_sig(tokens: &[TokenTree]) -> Option<ParsedFn> {
    let mut docs = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if let TokenTree::Punct(p) = &tokens[i] {
            if p.as_char() == '#' && i + 1 < tokens.len() {
                if let TokenTree::Group(g) = &tokens[i + 1] {
                    if g.delimiter() == Delimiter::Bracket {
                        let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                        if let Some(TokenTree::Ident(id)) = inner.first() {
                            if id.to_string() == "doc" {
                                if let Some(TokenTree::Literal(lit)) = inner.get(2) {
                                    docs.push(unquote_lit(&lit.to_string()).trim().to_string());
                                }
                            }
                        }
                        i += 2;
                        continue;
                    }
                }
            }
        }
        break;
    }

    let mut vis = String::new();
    if let Some(TokenTree::Ident(id)) = tokens.get(i) {
        if id.to_string() == "pub" {
            vis.push_str("pub");
            i += 1;
            if let Some(TokenTree::Group(g)) = tokens.get(i) {
                if g.delimiter() == Delimiter::Parenthesis {
                    vis.push_str(&format!("({})", g.stream()));
                    i += 1;
                }
            }
        }
    }

    while i < tokens.len() {
        if let TokenTree::Ident(id) = &tokens[i] {
            if id.to_string() == "fn" {
                i += 1;
                break;
            }
        }
        i += 1;
    }

    let name = match tokens.get(i)? {
        TokenTree::Ident(id) => {
            i += 1;
            id.to_string()
        }
        _ => return None,
    };

    let params_group = match tokens.get(i)? {
        TokenTree::Group(g) if g.delimiter() == Delimiter::Parenthesis => {
            i += 1;
            g
        }
        _ => return None,
    };

    let params = parse_params_list(params_group.stream());
    let mut ret = None;
    if let (Some(TokenTree::Punct(p1)), Some(TokenTree::Punct(p2))) = (tokens.get(i), tokens.get(i + 1)) {
        if p1.as_char() == '-' && p2.as_char() == '>' {
            i += 2;
            let mut rbuf = String::new();
            while i < tokens.len() {
                if let TokenTree::Group(g) = &tokens[i] {
                    if g.delimiter() == Delimiter::Brace {
                        break;
                    }
                }
                rbuf.push_str(&tokens[i].to_string());
                i += 1;
            }
            let trimmed = rbuf.trim().to_string();
            if !trimmed.is_empty() && trimmed != "()" {
                ret = Some(trimmed);
            }
        }
    }

    let doc = if docs.is_empty() { None } else { Some(docs.join(" ")) };
    Some(ParsedFn { vis, name, params, ret, doc })
}

fn parse_params_list(stream: TokenStream) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let list: Vec<TokenTree> = stream.into_iter().collect();
    let mut i = 0;
    while i < list.len() {
        while matches!(list.get(i), Some(TokenTree::Ident(id)) if id.to_string() == "mut") {
            i += 1;
        }
        let Some(TokenTree::Ident(pname)) = list.get(i) else {
            i += 1;
            continue;
        };
        i += 1;
        if !matches!(list.get(i), Some(TokenTree::Punct(p)) if p.as_char() == ':') {
            continue;
        }
        i += 1;
        let mut tbuf = String::new();
        while i < list.len() {
            if let TokenTree::Punct(p) = &list[i] {
                if p.as_char() == ',' {
                    i += 1;
                    break;
                }
            }
            tbuf.push_str(&list[i].to_string());
            i += 1;
        }
        out.push((pname.to_string(), tbuf.replace(' ', "")));
    }
    out
}

fn map_rust_type_to_tarsia(ty: &str) -> String {
    let clean = ty.replace(' ', "");
    if let Some(inner) = clean.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
        return format!("::oxide_tarsia::types::Type::Optional(Box::new({}))", map_rust_type_to_tarsia(inner));
    }
    match clean.as_str() {
        "f32" | "f64" => "::oxide_tarsia::types::Type::Float".into(),
        "i64" | "i32" | "u32" | "isize" | "usize" => "::oxide_tarsia::types::Type::Int".into(),
        "bool" => "::oxide_tarsia::types::Type::Bool".into(),
        "String" | "&str" => "::oxide_tarsia::types::Type::String".into(),
        "[f32;3]" | "Vec3" | "bevy::prelude::Vec3" => "::oxide_tarsia::types::Type::Vec3".into(),
        "[f32;2]" | "Vec2" | "bevy::prelude::Vec2" => "::oxide_tarsia::types::Type::Vec2".into(),
        "u64" => "::oxide_tarsia::types::Type::Entity(vec![])".into(),
        "()" => "::oxide_tarsia::types::Type::Void".into(),
        _ => "::oxide_tarsia::types::Type::Unknown".into(),
    }
}

fn extract_rust_arg(ty: &str, idx: usize) -> String {
    let clean = ty.replace(' ', "");
    if let Some(inner) = clean.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
        let inner_ext = extract_rust_arg(inner, idx);
        return format!(
            "args.get({idx}).and_then(|v| if v.is_some() {{ Some({inner_ext}) }} else {{ None }})"
        );
    }
    match clean.as_str() {
        "f32" => format!("args.get({idx}).map(|v| v.as_f32()).unwrap_or(0.0)"),
        "f64" => format!("args.get({idx}).map(|v| v.as_f32() as f64).unwrap_or(0.0)"),
        "i64" => format!("args.get({idx}).map(|v| v.as_i64()).unwrap_or(0)"),
        "i32" => format!("args.get({idx}).map(|v| v.as_i64() as i32).unwrap_or(0)"),
        "u32" => format!("args.get({idx}).map(|v| v.as_i64().max(0) as u32).unwrap_or(0)"),
        "usize" => format!("args.get({idx}).map(|v| v.as_i64().max(0) as usize).unwrap_or(0)"),
        "isize" => format!("args.get({idx}).map(|v| v.as_i64() as isize).unwrap_or(0)"),
        "bool" => format!("args.get({idx}).map(|v| v.as_bool()).unwrap_or(false)"),
        "String" => format!(
            "args.get({idx}).map(|v| match v {{ ::oxide_tarsia::vm::Value::String(s) => s.clone(), _ => String::new() }}).unwrap_or_default()"
        ),
        "[f32;3]" => format!(
            "args.get({idx}).map(|v| match v {{ ::oxide_tarsia::vm::Value::Vec3(a) => *a, _ => [0.0; 3] }}).unwrap_or([0.0; 3])"
        ),
        "[f32;2]" => format!(
            "args.get({idx}).map(|v| match v {{ ::oxide_tarsia::vm::Value::Vec2(a) => *a, _ => [0.0; 2] }}).unwrap_or([0.0; 2])"
        ),
        "u64" => format!(
            "args.get({idx}).map(|v| match v {{ ::oxide_tarsia::vm::Value::Entity(e) => *e, ::oxide_tarsia::vm::Value::Int(i) => *i as u64, _ => 0 }}).unwrap_or(0)"
        ),
        _ => format!("Default::default() /* unsupported arg {idx} */"),
    }
}

fn wrap_rust_ret(expr: &str, ty: &str) -> String {
    let clean = ty.replace(' ', "");
    if let Some(inner) = clean.strip_prefix("Option<").and_then(|s| s.strip_suffix('>')) {
        let inner_wrap = wrap_rust_ret("_inner", inner);
        return format!(
            "match {expr} {{ Some(_inner) => {inner_wrap}, None => ::oxide_tarsia::vm::Value::None }}"
        );
    }
    match clean.as_str() {
        "f32" => format!("::oxide_tarsia::vm::Value::Float({expr})"),
        "f64" => format!("::oxide_tarsia::vm::Value::Float(({expr}) as f32)"),
        "i64" => format!("::oxide_tarsia::vm::Value::Int({expr})"),
        "i32" | "u32" | "isize" | "usize" => format!("::oxide_tarsia::vm::Value::Int(({expr}) as i64)"),
        "bool" => format!("::oxide_tarsia::vm::Value::Bool({expr})"),
        "String" => format!("::oxide_tarsia::vm::Value::String({expr})"),
        "[f32;3]" => format!("::oxide_tarsia::vm::Value::Vec3({expr})"),
        "[f32;2]" => format!("::oxide_tarsia::vm::Value::Vec2({expr})"),
        "u64" => format!("::oxide_tarsia::vm::Value::Entity({expr})"),
        _ => format!("let _ = {expr}; ::oxide_tarsia::vm::Value::Void"),
    }
}

fn unquote_lit(raw: &str) -> String {
    let s = raw.trim();
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        s[1..s.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\n", "\n")
            .replace("\\\\", "\\")
    } else {
        s.to_string()
    }
}

fn compile_error(span: Span, msg: &str) -> TokenStream {
    let mut out = Vec::new();
    let mut id = Ident::new("compile_error", span);
    id.set_span(span);
    out.push(TokenTree::Ident(id));
    let mut bang = Punct::new('!', Spacing::Alone);
    bang.set_span(span);
    out.push(TokenTree::Punct(bang));
    let lit = TokenTree::Literal(Literal::string(msg));
    let group = Group::new(Delimiter::Parenthesis, TokenStream::from(lit));
    out.push(TokenTree::Group(group));
    out.push(TokenTree::Punct(Punct::new(';', Spacing::Alone)));
    out.into_iter().collect()
}
