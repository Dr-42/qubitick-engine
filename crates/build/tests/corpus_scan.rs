//! TEMPORARY scan: statement health of a corpus (var-fallback + refused files).

use std::path::PathBuf;

#[test]
fn scan_bt_corpus_statements() {
    let root = PathBuf::from(std::env::var("SCAN_CORPUS").unwrap_or_else(|_| "/tmp/bt_corpus".into()));
    let show_err = std::env::var("SCAN_SHOW_ERR").is_ok();
    let mut db = qubitick_db::open_in_memory().unwrap();
    qubitick_build::ingest_corpus(&mut db, &root).unwrap();
    let files = qubitick_build::walk_qbit(&root);
    let mut total = 0usize;
    let mut vars = 0usize;
    let mut bad: Vec<(String, String)> = Vec::new();
    for f in &files {
        let scope = qubitick_build::pipeline::scope_of_path(f);
        let ctx = qubitick_ctx::build_ctx(&db, &scope).unwrap();
        let src = std::fs::read_to_string(f).unwrap();
        let nodes = match qubitick_parse::parse_content(&ctx, &src) {
            Ok(nodes) => nodes,
            Err(e) => {
                eprintln!("REFUSED {}: {e}", f.display().to_string());
                continue;
            }
        };
        for n in &nodes {
            let stmts: Vec<&qubitick_model::Expr> = match n {
                qubitick_model::Node::Axiom(a) => a.statements.iter().collect(),
                qubitick_model::Node::Theorem(t) => vec![&t.statement],
                _ => Vec::new(),
            };
            for s in stmts {
                total += 1;
                if let qubitick_model::Expr::Var(raw) = s {
                    vars += 1;
                    bad.push((f.display().to_string(), raw.clone()));
                    if show_err {
                        match qubitick_parse::semantic::parse_expr(raw, &ctx) {
                            Ok(_) => eprintln!("ERR? {}: {raw}", f.display().to_string()),
                            Err(e) => eprintln!("ERR {}: {e}", f.display().to_string()),
                        }
                    }
                }
            }
        }
    }
    eprintln!("STATEMENTS total={total} var_fallback={vars}");
    for (f, raw) in &bad {
        let one = raw.chars().take(90).collect::<String>();
        eprintln!("  VAR {}: {one}", f.split('/').last().unwrap_or(f));
    }
    // THE COUNT IS A FENCE, not a goal: these statements fall back to raw text
    // while their roots stand (the `\forall p,q \in (V \times V)...` sort
    // compounds, set-brace rows, `\{...\}`-tokens, bare multi-letter idents
    // like `gA`/`XY`, and the M-statement double-colon binders that remain).
    // Each translate/parser root fixed LOWERS the fence; the build's 0-error
    // goal tracks the same list.
    assert!(vars <= 21, "{} var-fallback statements (fence: 21)", vars);
}