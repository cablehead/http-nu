use nu_protocol::{PipelineData, Value};

use crate::Engine;

fn eval_engine() -> Engine {
    let mut engine = Engine::new().unwrap();
    engine.add_custom_commands().unwrap();
    engine
}

#[cfg(feature = "cross-stream")]
#[test]
fn test_processor_base_command_surface() {
    use nu_protocol::engine::StateWorkingSet;

    let tmp = tempfile::TempDir::new().unwrap();
    let store = xs::store::Store::new(tmp.path().to_path_buf()).unwrap();
    let mut engine = Engine::new().unwrap();
    engine.add_processor_commands(&store).unwrap();

    // .mj and .md are present...
    let ws = StateWorkingSet::new(&engine.state);
    assert!(
        ws.find_decl(b".mj").is_some(),
        ".mj must be on the processor base"
    );
    assert!(
        ws.find_decl(b".md").is_some(),
        ".md must be on the processor base"
    );
    // ...and .static, an HTTP-handler command, is not.
    assert!(
        ws.find_decl(b".static").is_none(),
        ".static must not be on the processor base"
    );
}

#[test]
fn test_engine_eval() {
    let mut engine = Engine::new().unwrap();
    engine
        .parse_closure(r#"{|request| "hello world" }"#, None)
        .unwrap();

    let test_value = Value::test_string("hello world");
    let result = engine
        .run_closure(test_value, PipelineData::empty())
        .unwrap();

    assert!(result
        .into_value(nu_protocol::Span::test_data())
        .unwrap()
        .as_str()
        .unwrap()
        .contains("hello world"));
}

#[test]
fn test_closure_no_args() {
    let mut engine = Engine::new().unwrap();

    // Try to parse a closure with no arguments
    let result = engine.parse_closure(r#"{|| "hello world" }"#, None);

    // Assert the error contains the expected message
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("Closure must accept exactly one request argument, found 0"));
}

#[test]
fn test_mj_compile_inline() {
    let mut engine = eval_engine();
    let result = engine
        .eval(r#".mj compile --inline "Hello, {{ name }}""#, None)
        .unwrap();
    assert_eq!(result.get_type().to_string(), "CompiledTemplate");
}

#[test]
fn test_mj_compile_inline_html_record() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#".mj compile --inline {__html: "Hello, {{ name }}"}"#,
            None,
        )
        .unwrap();
    assert_eq!(result.get_type().to_string(), "CompiledTemplate");
}

#[test]
fn test_mj_compile_syntax_error() {
    let mut engine = eval_engine();
    let result = engine.eval(r#".mj compile --inline "Hello, {{ name""#, None);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("compile error"));
}

#[test]
fn test_mj_compile_no_template() {
    let mut engine = eval_engine();
    let result = engine.eval(r#".mj compile"#, None);
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("No template specified"));
}

#[test]
fn test_mj_render() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#"let tpl = (.mj compile --inline "Hello, {{ name }}"); {name: "World"} | .mj render $tpl"#,
            None,
        )
        .unwrap();
    assert_eq!(result.as_str().unwrap(), "Hello, World");
}

#[test]
fn test_mj_render_loop() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#"let tpl = (.mj compile --inline "{% for i in items %}{{ i }}{% endfor %}"); {items: [1, 2, 3]} | .mj render $tpl"#,
            None,
        )
        .unwrap();
    assert_eq!(result.as_str().unwrap(), "123");
}

#[test]
fn test_mj_render_missing_var() {
    let mut engine = eval_engine();
    // MiniJinja renders missing variables as empty by default
    let result = engine
        .eval(
            r#"let tpl = (.mj compile --inline "Hello, {{ name }}"); {} | .mj render $tpl"#,
            None,
        )
        .unwrap();
    assert_eq!(result.as_str().unwrap(), "Hello, ");
}

#[test]
fn test_mj_compile_describe() {
    let mut engine = eval_engine();
    let result = engine
        .eval(r#".mj compile --inline "test template" | describe"#, None)
        .unwrap();
    assert_eq!(result.as_str().unwrap(), "CompiledTemplate");
}

#[test]
fn test_closure_captures_outer_variables() {
    let mut engine = Engine::new().unwrap();
    engine
        .parse_closure(r#"let x = "captured"; {|req| $x}"#, None)
        .unwrap();

    let result = engine
        .run_closure(Value::test_nothing(), PipelineData::empty())
        .unwrap();

    assert_eq!(
        result
            .into_value(nu_protocol::Span::test_data())
            .unwrap()
            .as_str()
            .unwrap(),
        "captured"
    );
}

#[test]
fn test_highlight_rust() {
    let mut engine = eval_engine();
    let result = engine
        .eval(r#""fn main() {}" | .highlight rust | get __html"#, None)
        .unwrap();
    let html = result.as_str().unwrap();
    assert!(html.contains("span"));
    assert!(html.contains("source rust"));
}

#[test]
fn test_highlight_nushell() {
    let mut engine = eval_engine();
    let result = engine
        .eval(r#""{|req| $req.path}" | .highlight nu | get __html"#, None)
        .unwrap();
    let html = result.as_str().unwrap();
    assert!(html.contains("span"));
    assert!(html.contains("source nu"));
}

#[test]
fn test_highlight_theme_list() {
    let mut engine = eval_engine();
    let result = engine.eval(r#".highlight theme"#, None).unwrap();
    let themes = result.as_list().unwrap();
    assert!(!themes.is_empty());
    // Check for some known themes
    let theme_names: Vec<_> = themes.iter().filter_map(|v| v.as_str().ok()).collect();
    assert!(theme_names.contains(&"Dracula"));
    assert!(theme_names.contains(&"Monokai Extended"));
}

#[test]
fn test_highlight_theme_css() {
    let mut engine = eval_engine();
    let result = engine.eval(r#".highlight theme Dracula"#, None).unwrap();
    let css = result.as_str().unwrap();
    assert!(css.contains("color:"));
    assert!(css.contains("background-color:"));
}

#[test]
fn test_highlight_lang_list() {
    let mut engine = eval_engine();
    let result = engine.eval(r#".highlight lang"#, None).unwrap();
    let langs = result.as_list().unwrap();
    assert!(!langs.is_empty());
    // Check structure: each item should have name and extensions
    let first = langs.first().unwrap().as_record().unwrap();
    assert!(first.get("name").is_some());
    assert!(first.get("extensions").is_some());
    // Check Nushell is present with "nu" extension
    let has_nushell = langs.iter().any(|v| {
        let rec = v.as_record().unwrap();
        rec.get("name").unwrap().as_str().unwrap() == "Nushell"
    });
    assert!(has_nushell);
}

#[test]
fn test_md_basic() {
    let mut engine = eval_engine();
    let result = engine
        .eval(r##""# Hello" | .md | get __html"##, None)
        .unwrap();
    let html = result.as_str().unwrap();
    assert_eq!(html, "<h1>Hello</h1>\n");
}

#[test]
fn test_md_formatting() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#""Some **bold** and *italic* text." | .md | get __html"#,
            None,
        )
        .unwrap();
    let html = result.as_str().unwrap();
    assert!(html.contains("<strong>bold</strong>"));
    assert!(html.contains("<em>italic</em>"));
}

#[test]
fn test_md_code_block_highlighted() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#""```rust
fn main() {}
```" | .md | get __html"#,
            None,
        )
        .unwrap();
    let html = result.as_str().unwrap();
    assert!(html.contains("<pre><code class=\"language-rust\">"));
    assert!(html.contains("source rust"));
    assert!(html.contains("</code></pre>"));
}

#[test]
fn test_md_code_block_lang_xss() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#""```x\"><svg/onload=alert(1)>
code
```" | .md | get __html"#,
            None,
        )
        .unwrap();
    let html = result.as_str().unwrap();
    // The language must be escaped in the class attribute
    assert!(!html.contains("<svg"));
    assert!(html.contains("class=\"language-x&quot;&gt;&lt;svg&#x2f;onload=alert(1)&gt;\""));
}

#[test]
fn test_md_code_block_no_lang() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#""```
plain code
```" | .md | get __html"#,
            None,
        )
        .unwrap();
    let html = result.as_str().unwrap();
    assert!(html.contains("<pre><code>"));
    assert!(!html.contains("class=\"language-"));
}

#[test]
fn test_md_escapes_html_in_untrusted_string() {
    let mut engine = eval_engine();
    let result = engine
        .eval(r#""<script>evil()</script>" | .md | get __html"#, None)
        .unwrap();
    let html = result.as_str().unwrap();
    // Should be escaped, not raw
    assert!(html.contains("&lt;script&gt;"));
    assert!(!html.contains("<script>"));
}

#[test]
fn test_md_passes_html_in_trusted_record() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#"{__html: "<strong>bold</strong>"} | .md | get __html"#,
            None,
        )
        .unwrap();
    let html = result.as_str().unwrap();
    // Should pass through raw
    assert!(html.contains("<strong>bold</strong>"));
}

#[test]
fn test_md_autolink_still_works() {
    let mut engine = eval_engine();
    let result = engine
        .eval(r#""<http://example.com>" | .md | get __html"#, None)
        .unwrap();
    let html = result.as_str().unwrap();
    // Autolink should become a proper link, not escaped
    assert!(html.contains("href=\"http://example.com\""));
}

#[test]
fn test_md_links_bare_addresses() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#""Visit www.example.com, https://example.com/a_(b). or me@example.com" | .md | get __html"#,
            None,
        )
        .unwrap();
    let html = result.as_str().unwrap();
    assert_eq!(
        html,
        "<p>Visit <a href=\"http://www.example.com\">www.example.com</a>, <a href=\"https://example.com/a_(b)\">https://example.com/a_(b)</a>. or <a href=\"mailto:me@example.com\">me@example.com</a></p>\n"
    );
}

#[test]
fn test_md_leaves_addresses_in_code_and_links() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#""`https://a.com` [see https://b.com](https://b.com)

```
https://c.com
```" | .md | get __html"#,
            None,
        )
        .unwrap();
    let html = result.as_str().unwrap();
    assert!(html.contains("<code>https://a.com</code>"));
    assert!(html.contains("<a href=\"https://b.com\">see https://b.com</a>"));
    assert!(!html.contains("href=\"https://c.com\""));
    assert_eq!(html.matches("<a ").count(), 1);
}

#[test]
fn test_md_leaves_file_names_alone() {
    let mut engine = eval_engine();
    let result = engine
        .eval(r#""Edit README.md and serve.nu." | .md | get __html"#, None)
        .unwrap();
    assert_eq!(
        result.as_str().unwrap(),
        "<p>Edit README.md and serve.nu.</p>\n"
    );
}

#[test]
fn test_md_leaves_addresses_in_raw_html_links() {
    let mut engine = eval_engine();
    let result = engine
        .eval(
            r#"{__html: "<a href=\"https://d.com\">https://d.com</a>"} | .md | get __html"#,
            None,
        )
        .unwrap();
    let html = result.as_str().unwrap();
    assert_eq!(html.matches("<a ").count(), 1);
}

#[test]
fn test_md_record_without_html_errors() {
    let mut engine = eval_engine();
    let result = engine.eval(r#"{foo: "bar"} | .md"#, None);
    assert!(result.is_err());
}

#[test]
fn test_run_happy_path() {
    let mut engine = eval_engine();
    let result = engine
        .eval(r#""hello" | .run '$in | str uppercase'"#, None)
        .unwrap();
    assert_eq!(result.as_str().unwrap(), "HELLO");
}

#[test]
fn test_run_parse_error() {
    let mut engine = eval_engine();
    let result = engine.eval(r#""x" | .run 'let ='"#, None);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("Parse error"));
}

#[test]
fn test_run_parse_error_includes_source_excerpt() {
    let mut engine = eval_engine();
    let result = engine.eval(r#""foo" | .run 'str upcaes "x" "y"'"#, None);
    let err = result.unwrap_err().to_string();
    assert!(err.contains("Parse error"));
    assert!(
        err.contains("str upcaes"),
        "missing source excerpt in: {err}"
    );
    assert!(err.contains("<.run>"), "missing file label in: {err}");
}

#[test]
fn test_run_parse_error_multiple_surfaced() {
    let mut engine = eval_engine();
    let result = engine.eval(r#""x" | .run 'let = ; let = '"#, None);
    let err = result.unwrap_err().to_string();
    let count = err.matches("Missing argument to `=`").count();
    assert!(count >= 2, "expected both parse errors in: {err}");
}

#[test]
fn test_run_runtime_error_propagates() {
    let mut engine = eval_engine();
    let result = engine.eval(r#""x" | .run 'error make {msg: "boom"}'"#, None);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("boom"));
}

#[test]
fn test_run_sandbox_drops_defs() {
    let mut engine = eval_engine();
    // First call defines `foo`; sandbox should drop after the call returns.
    engine
        .eval(r#""x" | .run 'def foo [] { 42 }; foo'"#, None)
        .unwrap();
    // Second call must not see `foo`.
    let result = engine.eval(r#""x" | .run 'foo'"#, None);
    assert!(result.is_err());
}
