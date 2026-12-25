//! Safe Mermaid preview parser.
//!
//! Only a compact subset of flowchart/graph and simple sequence diagrams is parsed and rendered
//! as plain text boxes/edges by the view layer. Labels are never interpreted as HTML, Markdown,
//! scripts or URLs and no network/script execution occurs. Syntax errors return a message so the
//! caller can fall back to the original fenced code block.

use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MermaidDirection {
    TopDown,
    BottomUp,
    LeftRight,
    RightLeft,
}

impl MermaidDirection {
    pub fn id(self) -> &'static str {
        match self {
            Self::TopDown => "TD",
            Self::BottomUp => "BT",
            Self::LeftRight => "LR",
            Self::RightLeft => "RL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MermaidNode {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MermaidEdge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub dashed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MermaidDiagram {
    pub kind: String,
    pub direction: MermaidDirection,
    pub nodes: Vec<MermaidNode>,
    pub edges: Vec<MermaidEdge>,
}

const MAX_SOURCE_BYTES: usize = 32 * 1024;
const MAX_NODES: usize = 128;
const MAX_EDGES: usize = 256;

thread_local! {
    static MERMAID_CACHE: RefCell<HashMap<String, Result<MermaidDiagram, String>>> =
        RefCell::new(HashMap::new());
}

/// Parse with a small bounded per-thread cache keyed by source (re-renders during streaming and
/// scrolling do not re-parse unchanged diagrams).
pub fn parse_cached(code: &str) -> Result<MermaidDiagram, String> {
    MERMAID_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(cached) = cache.get(code) {
            return cached.clone();
        }
        if cache.len() >= 64 {
            cache.clear();
        }
        let result = parse(code);
        cache.insert(code.to_owned(), result.clone());
        result
    })
}

pub fn parse(code: &str) -> Result<MermaidDiagram, String> {
    if code.len() > MAX_SOURCE_BYTES {
        return Err("diagram is too large for the safe preview".to_owned());
    }
    let trimmed = code.trim().trim_start_matches('\u{feff}');
    if trimmed.is_empty() {
        return Err("empty diagram".to_owned());
    }
    let mut lines = trimmed
        .lines()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty() && !line.starts_with("%%"))
        .peekable();
    let Some(header) = lines.next() else {
        return Err("empty diagram".to_owned());
    };
    let lower_header = header.to_ascii_lowercase();
    if lower_header.starts_with("sequencediagram") {
        return parse_sequence(lines);
    }
    let first = header
        .split(|c: char| c.is_whitespace() || c == ';')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(first.as_str(), "graph" | "flowchart") {
        return Err(format!(
            "unsupported diagram type `{header}`; supported: graph/flowchart and sequenceDiagram"
        ));
    }
    let direction = match header.split(|c: char| c.is_whitespace() || c == ';').nth(1) {
        None | Some("") => MermaidDirection::TopDown,
        Some(dir) => match dir.to_ascii_uppercase().as_str() {
            "TD" | "TB" => MermaidDirection::TopDown,
            "BT" => MermaidDirection::BottomUp,
            "LR" => MermaidDirection::LeftRight,
            "RL" => MermaidDirection::RightLeft,
            other => return Err(format!("unsupported diagram direction `{other}`")),
        },
    };
    let mut diagram = MermaidDiagram {
        kind: "flowchart".to_owned(),
        direction,
        nodes: Vec::new(),
        edges: Vec::new(),
    };
    let mut node_index: HashMap<String, usize> = HashMap::new();
    let mut parse_error = None;
    for (line_number, raw_line) in lines.enumerate() {
        for statement in split_statements(raw_line) {
            let statement = statement.trim();
            if statement.is_empty()
                || statement.starts_with("subgraph")
                || statement == "end"
                || statement.starts_with("classDef ")
                || statement.starts_with("class ")
                || statement.starts_with("style ")
                || statement.starts_with("linkStyle ")
                || statement.starts_with("click ")
                || statement.starts_with("direction ")
            {
                // Styling/click handlers are intentionally ignored: no scripts or URLs run.
                continue;
            }
            if let Err(error) =
                parse_flow_statement(statement, &mut diagram, &mut node_index, line_number + 1)
            {
                parse_error = Some(error);
                break;
            }
        }
        if parse_error.is_some() {
            break;
        }
    }
    if let Some(error) = parse_error {
        return Err(error);
    }
    if diagram.nodes.is_empty() {
        return Err("diagram has no nodes".to_owned());
    }
    Ok(diagram)
}

fn parse_sequence<'a>(lines: impl Iterator<Item = &'a str>) -> Result<MermaidDiagram, String> {
    let mut diagram = MermaidDiagram {
        kind: "sequence".to_owned(),
        direction: MermaidDirection::LeftRight,
        nodes: Vec::new(),
        edges: Vec::new(),
    };
    let mut node_index = HashMap::new();
    for (line_number, line) in lines.enumerate() {
        let line = line.trim();
        if line.is_empty()
            || line == "autonumber"
            || line.starts_with("activate ")
            || line.starts_with("deactivate ")
            || line.starts_with("Note ")
            || line.starts_with("note ")
            || line.starts_with("loop ")
            || line == "end"
        {
            continue;
        }
        if let Some(rest) = line.strip_prefix("participant ") {
            let (id, label) = if let Some((id, label)) = rest.split_once(" as ") {
                (id.trim(), label.trim())
            } else {
                (rest.trim(), rest.trim())
            };
            ensure_node(id, label, &mut diagram, &mut node_index, line_number + 1)?;
            continue;
        }
        let Some((left, right)) = line.split_once(':').or(Some((line, ""))) else {
            continue;
        };
        let left = left.trim();
        let label = clean_label(right.trim());
        let Some((from, message, dashed)) = split_sequence_arrow(left) else {
            return Err(format!(
                "line {}: expected a sequence arrow",
                line_number + 1
            ));
        };
        ensure_node(&from, &from, &mut diagram, &mut node_index, line_number + 1)?;
        ensure_node(
            &message,
            &message,
            &mut diagram,
            &mut node_index,
            line_number + 1,
        )?;
        if diagram.edges.len() >= MAX_EDGES {
            return Err("diagram has too many edges for the safe preview".to_owned());
        }
        diagram.edges.push(MermaidEdge {
            from,
            to: message,
            label: (!label.is_empty()).then_some(label),
            dashed,
        });
    }
    if diagram.nodes.is_empty() {
        return Err("diagram has no participants".to_owned());
    }
    Ok(diagram)
}

fn split_sequence_arrow(text: &str) -> Option<(String, String, bool)> {
    for (operator, dashed) in [("-->>", true), ("->>", false), ("-->", true), ("->", false)] {
        if let Some((from, to)) = text.split_once(operator) {
            let from = from.trim();
            let to = to.trim();
            if !from.is_empty() && !to.is_empty() {
                return Some((from.to_owned(), to.to_owned(), dashed));
            }
        }
    }
    None
}

fn split_statements(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote = None;
    for ch in line.chars() {
        if let Some(q) = quote {
            current.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                current.push(ch);
            }
            '[' | '(' | '{' => {
                depth += 1;
                current.push(ch);
            }
            ']' | ')' | '}' => {
                depth = depth.saturating_sub(1);
                current.push(ch);
            }
            ';' if depth == 0 => {
                out.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    out.push(current);
    out
}

fn parse_flow_statement(
    statement: &str,
    diagram: &mut MermaidDiagram,
    node_index: &mut HashMap<String, usize>,
    line: usize,
) -> Result<(), String> {
    let bytes = statement.as_bytes();
    let mut cursor = 0usize;
    let mut depth = 0usize;
    let mut quote = None;
    let mut operators: Vec<(usize, usize, bool)> = Vec::new();
    while cursor < bytes.len() {
        let ch = bytes[cursor] as char;
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            cursor += 1;
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                cursor += 1;
            }
            '[' | '(' | '{' => {
                depth += 1;
                cursor += 1;
            }
            ']' | ')' | '}' => {
                depth = depth.saturating_sub(1);
                cursor += 1;
            }
            _ if depth == 0 => {
                let rest = &statement[cursor..];
                let matched = [
                    ("-.->", 4, true),
                    ("<-->", 4, false),
                    ("==>", 3, false),
                    ("-->", 3, false),
                    ("---", 3, false),
                    ("-.-", 3, true),
                ]
                .into_iter()
                .find(|(op, _, _)| rest.starts_with(op));
                if let Some((op, len, dashed)) = matched {
                    operators.push((cursor, len, dashed || op.starts_with('-')));
                    cursor += len;
                } else {
                    cursor += 1;
                }
            }
            _ => cursor += 1,
        }
    }
    if operators.is_empty() {
        parse_node_segment(statement, diagram, node_index, line)?;
        return Ok(());
    }
    let first_end = operators[0].0;
    let mut previous =
        parse_node_segment(statement[..first_end].trim(), diagram, node_index, line)?;
    for (index, (start, len, dashed)) in operators.iter().enumerate() {
        let after = start + len;
        let segment_end = operators
            .get(index + 1)
            .map(|(next, _, _)| *next)
            .unwrap_or(statement.len());
        let mut right = statement[after..segment_end].trim();
        let mut edge_label = None;
        if right.starts_with('|')
            && let Some(close) = right[1..].find('|')
        {
            edge_label = Some(clean_label(&right[1..1 + close]));
            right = right[close + 2..].trim();
        }
        let next_node = parse_node_segment(right, diagram, node_index, line)?;
        if diagram.edges.len() >= MAX_EDGES {
            return Err("diagram has too many edges for the safe preview".to_owned());
        }
        diagram.edges.push(MermaidEdge {
            from: previous.clone(),
            to: next_node.clone(),
            label: edge_label.filter(|label| !label.is_empty()),
            dashed: *dashed,
        });
        previous = next_node;
    }
    Ok(())
}

fn parse_node_segment(
    raw: &str,
    diagram: &mut MermaidDiagram,
    node_index: &mut HashMap<String, usize>,
    line: usize,
) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(format!("line {line}: expected a node before/after an edge"));
    }
    let bytes = raw.as_bytes();
    let mut id_end = 0usize;
    while id_end < bytes.len() {
        let ch = bytes[id_end] as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            id_end += 1;
        } else {
            break;
        }
    }
    if id_end == 0 {
        return Err(format!(
            "line {line}: invalid node id in `{}`",
            clean_label(raw)
        ));
    }
    let id = raw[..id_end].to_owned();
    let rest = raw[id_end..].trim();
    let label = if rest.is_empty() {
        id.clone()
    } else {
        let stripped = strip_node_delimiters(rest)
            .ok_or_else(|| format!("line {line}: invalid node shape for `{}`", clean_label(raw)))?;
        clean_label(stripped)
    };
    ensure_node(&id, &label, diagram, node_index, line)?;
    Ok(id)
}

fn strip_node_delimiters(rest: &str) -> Option<&str> {
    for (open, close) in [
        ("((", "))"),
        ("[", "]"),
        ("(", ")"),
        ("{", "}"),
        (">", "]"),
        ("[/", "/]"),
        ("[\\", "\\]"),
    ] {
        if let Some(inner) = rest
            .strip_prefix(open)
            .and_then(|inner| inner.strip_suffix(close))
        {
            return Some(inner);
        }
    }
    None
}

fn ensure_node(
    id: &str,
    label: &str,
    diagram: &mut MermaidDiagram,
    node_index: &mut HashMap<String, usize>,
    line: usize,
) -> Result<(), String> {
    let id = id.trim();
    if id.is_empty() {
        return Err(format!("line {line}: empty node id"));
    }
    if let Some(index) = node_index.get(id) {
        if diagram.nodes[*index].label == id && label != id {
            diagram.nodes[*index].label = clean_label(label);
        }
        return Ok(());
    }
    if diagram.nodes.len() >= MAX_NODES {
        return Err("diagram has too many nodes for the safe preview".to_owned());
    }
    let index = diagram.nodes.len();
    node_index.insert(id.to_owned(), index);
    diagram.nodes.push(MermaidNode {
        id: id.to_owned(),
        label: clean_label(label),
    });
    Ok(())
}

fn clean_label(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'').trim();
    let mut out = String::new();
    for ch in trimmed.chars() {
        if ch.is_control() {
            continue;
        }
        out.push(ch);
        if out.chars().count() >= 160 {
            out.push('…');
            break;
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flowchart_nodes_shapes_edges_labels_and_directions() {
        let diagram = parse(
            "flowchart LR\n%% comment\nA[Start] --> B{Check}\nB -->|yes| C((Done))\nC -.-> D[End]\nclassDef danger fill:#f00\nclick A javascript:alert(1)\n",
        )
        .unwrap();
        assert_eq!(diagram.direction, MermaidDirection::LeftRight);
        assert_eq!(diagram.nodes.len(), 4);
        assert_eq!(diagram.nodes[0].label, "Start");
        assert_eq!(diagram.nodes[1].label, "Check");
        assert_eq!(diagram.nodes[2].label, "Done");
        assert_eq!(diagram.edges.len(), 3);
        assert_eq!(diagram.edges[0].from, "A");
        assert_eq!(diagram.edges[0].to, "B");
        assert_eq!(diagram.edges[1].label.as_deref(), Some("yes"));
        assert!(diagram.edges[2].dashed);
        // Labels stay plain text even if they contain markup-like source.
        let html = parse("graph TD\nA[\"<script>alert(1)</script>\"] --> B").unwrap();
        assert_eq!(html.nodes[0].label, "<script>alert(1)</script>");
        assert!(
            html.nodes
                .iter()
                .all(|node| !node.label.contains("javascript:"))
        );
    }

    #[test]
    fn syntax_errors_and_unsupported_types_fail_for_code_fallback() {
        assert!(parse("").is_err());
        assert!(
            parse("pie title Bad")
                .unwrap_err()
                .contains("unsupported diagram type")
        );
        assert!(parse("flowchart TD\nA --> ").is_err());
        assert!(parse("flowchart TD\n--> B").is_err());
        assert!(parse("flowchart TD\nA[unterminated").is_err());
        assert!(parse("flowchart TD\nA --> B\nC -->").is_err());
    }

    #[test]
    fn parses_simple_sequence_diagram_and_caches_results() {
        let source = "sequenceDiagram\nparticipant A as Client\nparticipant B as Server\nA->>B: hello\nB-->>A: done";
        let first = parse_cached(source).unwrap();
        assert_eq!(first.kind, "sequence");
        assert_eq!(first.nodes.len(), 2);
        assert_eq!(first.nodes[1].label, "Server");
        assert_eq!(first.edges.len(), 2);
        assert_eq!(first.edges[0].label.as_deref(), Some("hello"));
        assert!(first.edges[1].dashed);
        assert_eq!(parse_cached(source).unwrap(), first);
    }
}
