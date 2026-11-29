fn main() {
    let corpus = std::path::Path::new("/tmp/bt_corpus");
    let mut conn = qubitick_db::open_in_memory().unwrap();
    qubitick_build::ingest_corpus(&mut conn, corpus).unwrap();
    let scope = qubitick_build::walk_qbit(corpus).first().map(|f| qubitick_build::pipeline::scope_of_path(f)).unwrap();
    let ctx = qubitick_ctx::build_ctx(&conn, &scope).unwrap();
    for r in ctx.symbols() {
        if r.tex == "S_\\Xi" || (r.tex == "S" && r.kind == "notation") {
            println!("{}: kind={} tex={:?} lean={:?} home={}", r.id, r.kind, r.tex, r.lean_name, r.home_node);
        }
    }
}
