//! Regression tests for the native `rune_mermaid` renderer integration.

use rune_mermaid::{DiagramStyle, try_render, try_render_svg};

const TRIGGER_FLOW: &str = r#"flowchart TD
    START["Wyzwalacz: tick co 30 s,<br/>zmiana stanu encji, preset, tryb"] --> READ["Odczyt każdego<br/>członka: temperatura bieżąca · nastawa · okno"]
    READ --> SUP{"Nastawa zmieniona<br/>w ostatnich 120 s<br/>skokiem mniejszym niż 1,0 °C?"}
    SUP -- "tak" --> SETTLING["settling<br/>pomijany do końca karencji"]
    SUP -- "nie" --> USABLE["Wyłączony / brak danych<br/>okno otwarte?"]
    ANY -- "tak: demand = true" --> HOLD["Blokada min_off<br/>(piec świeżo wyłączony)?"]
    HOLD -- "nie" --> ON["przekaźnik ON"]
"#;

#[test]
fn native_renderer_draws_arrows_breaks_and_quoted_edge_labels() {
    for dark in [true, false] {
        let style = DiagramStyle::neutral(dark);
        let el = try_render(TRIGGER_FLOW, &style).expect("trigger flowchart supported");
        let _ = el;
        let svg = try_render_svg(TRIGGER_FLOW, &style).expect("svg export");
        // Real arrowheads are closed triangle paths (… Z), not just text/boxes.
        assert!(
            svg.matches(" Z\"").count() >= 4,
            "expected closed arrowhead polygons in SVG, got {}",
            svg.matches(" Z\"").count()
        );
        assert!(
            svg.contains("fill=\"none\""),
            "edges should draw as strokes"
        );
        // <br/> labels are real line breaks, not literal markup.
        assert!(
            !svg.contains("&lt;br"),
            "literal <br> leaked into diagram labels"
        );
        assert!(svg.contains("Wyzwalacz"), "node label missing");
        assert!(svg.contains("settling"), "node label missing");
        assert!(svg.contains("tak"), "edge label missing");
        assert!(svg.contains("nie"), "edge label missing");
    }
}

#[test]
fn unsupported_mermaid_type_returns_error_for_code_fallback() {
    let style = DiagramStyle::neutral(true);
    assert!(try_render("kanban\n  todo: x", &style).is_err());
    assert!(try_render_svg("flowchart TD\n  A --> B", &style).is_ok());
}
