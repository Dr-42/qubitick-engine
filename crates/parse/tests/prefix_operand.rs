//! PREFIX-OPERAND ORDER: a prefix glyph's operand is a PRIMARY, never an operator.
//!
//! A 1-arity glyph (`\mathfrak{L} a`, `\neg a` — role `prefix`) used to swallow
//! whatever followed it: `\mathfrak{L} \wedge p` became `Apply(𝔏, [∧])`, the
//! mis-grouped term then let a mid-expression `\neg` fold as a BINARY level-0
//! operator, and A_A_5's `\mathcal K \Delta \mathfrak L \wedge \neg(\mathcal K
//! \cap \mathfrak L = \mathcal K)` parsed as `Apply(neg, [Δ K 𝔏(∧), K∩𝔏=K])` —
//! a two-argument negation. The operand of a prefix glyph must not begin with a
//! declared operator (infix role, connective/relation facet, collector), and a
//! prefix glyph after a complete operand is not an infix it can fold into.

use qubitick_db::queries::SymbolRow;

fn row(id: i64, tex: &str, role: Option<&str>, facets: u32) -> SymbolRow {
    SymbolRow {
        facets,
        id,
        scope: "Era0/Strata0".into(),
        tex: tex.into(),
        display: tex.into(),
        lean_name: tex
            .trim_start_matches('\\')
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect(),
        trigger: None,
        kind: "notation".into(),
        role: role.map(|s| s.into()),
        precedence: None,
        home_node: 1,
        elab: None,
        binder_kind: None,
    }
}

fn ctx() -> qubitick_ctx::Ctx {
    qubitick_ctx::Ctx::from_rows(
        "Era0/Strata0",
        vec![
            row(10, "\\mathfrak{L}", Some("prefix"), 0),
            row(11, "\\neg", Some("prefix"), 0),
            row(12, "\\wedge", Some("connective"), 0),
            row(13, "\\Delta", Some("infix"), 0),
            row(14, "\\cap", Some("infix"), 0),
            row(15, "\\mathcal{K}", None, 0),
            row(16, "\\mathfrak{E}", None, 0),
            // `\in` is a relation: `Role: relation` sets the Relation facet bit.
            row(17, r"\in", None, qubitick_model::corpus::Facet::Relation.bits()),
            // `|` is a norm pair: the collector facet marks the bracket glyph.
            row(20, "|", None, qubitick_model::corpus::Facet::Collector.bits()),
        ],
    )
}

fn show(e: &qubitick_model::Expr) -> String {
    format!("{e:?}")
}

#[test]
fn prefix_operand_never_an_infix_operator() {
    // `\mathfrak{L} \wedge p`: `\wedge` is a declared infix, not an operand —
    // the old parse was `Apply(𝔏, [∧])` followed by a dangling `p`.
    let e = qubitick_parse::parse_expr(r"\mathfrak{L} \wedge p", &ctx()).unwrap();
    assert_eq!(show(&e), "Apply(AtomicComposite { primary: 12, mods: Mods { l_sup: None, r_sup: None, l_sub: None, r_sub: None } }, [Sym(AtomicComposite { primary: 10, mods: Mods { l_sup: None, r_sup: None, l_sub: None, r_sub: None } }), Var(\"p\")])");
}

#[test]
fn prefix_operand_never_a_relation() {
    // `\mathfrak{L} \in \mathfrak{E}` (A_A_3): `\in` binds the relation, so
    // `𝔏` stays a bare symbol and nothing applies to `\in`.
    let e = qubitick_parse::parse_expr(r"\mathfrak{L} \in \mathfrak{E}", &ctx()).unwrap();
    let qubitick_model::Expr::Apply(h, args) = &e else {
        panic!("expected a relation application, got {e:?}");
    };
    assert_eq!(h.primary, 17, "head must be \\in: {e:?}");
    assert_eq!(args.len(), 2);
    let qubitick_model::Expr::Sym(s) = &args[0] else {
        panic!("left operand must stay a bare symbol: {e:?}");
    };
    assert_eq!(s.primary, 10, "left operand must be 𝔏: {e:?}");
}

#[test]
fn mid_expression_prefix_is_not_an_infix() {
    // A_A_5's own mis-parse: the corpus's completion axiom used to come out as
    // `Apply(neg, [Δ K 𝔏(∧), (K ∩ 𝔏) = K])` — a TWO-argument negation. The
    // negation binds its own operand and the conjunction folds left:
    // `∧ (Δ K 𝔏) (¬ (Eq (∩ K 𝔏) K))`.
    let e = qubitick_parse::parse_expr(
        r"\mathcal{K} \Delta \mathfrak{L} \wedge \neg(\mathcal{K} \cap \mathfrak{L} = \mathcal{K})",
        &ctx(),
    )
    .unwrap();
    let qubitick_model::Expr::Apply(conj, args) = &e else {
        panic!("expected a conjunction, got {e:?}");
    };
    assert_eq!(conj.primary, 12, "head must be \\wedge: {e:?}");
    assert_eq!(args.len(), 2);
    let qubitick_model::Expr::Apply(delta, dargs) = &args[0] else {
        panic!("left conjunct must be Δ..: {e:?}");
    };
    assert_eq!(delta.primary, 13, "left conjunct head must be \\Delta: {e:?}");
    assert_eq!(dargs.len(), 2);
    let qubitick_model::Expr::Apply(neg, nargs) = &args[1] else {
        panic!("right conjunct must be ¬..: {e:?}");
    };
    assert_eq!(neg.primary, 11, "right conjunct head must be \\neg: {e:?}");
    assert_eq!(nargs.len(), 1, "\\neg must take ONE operand: {e:?}");
}

#[test]
fn bracketed_binder_body_parses() {
    // `\forall P \subseteq \tau : [ ( \tau_0 \in P ) ]` — the corpus wraps a
    // binder body in `[ ... ]`, and the bracket reads as a grouping. Before the
    // LBracket arm, the whole statement refused ("expected an expression").
    let e = qubitick_parse::parse_expr(
        r"\forall P : x, [ ( a \in P \wedge Q ) ]",
        &ctx(),
    )
    .unwrap();
    let qubitick_model::Expr::Binder(kind, _, body) = &e else {
        panic!("expected a binder, got {e:?}");
    };
    assert_eq!(*kind, qubitick_model::BinderKind::Forall);
    let qubitick_model::Expr::Apply(conj, args) = body.as_ref() else {
        panic!("bracket body must reach the conjunction: {e:?}");
    };
    assert_eq!(conj.primary, 12, "head must be \\wedge: {e:?}");
    assert_eq!(args.len(), 2);
}

#[test]
fn norms_fold_inside_infix_rhs() {
    // `x \wedge |a| = y`: the norm on the RIGHT of a connective used to be left
    // as a bare opener symbol, and the infix fold consumed the interior as an
    // OPERATOR.
    let e = qubitick_parse::parse_expr(r"x \wedge |a| = y", &ctx()).unwrap();
    let qubitick_model::Expr::Apply(conj, cargs) = &e else {
        panic!("expected a conjunction at the top, got {e:?}");
    };
    assert_eq!(conj.primary, 12);
    let qubitick_model::Expr::Apply(eq, args) = &cargs[1] else {
        panic!("right of \\wedge must be the equality: {e:?}");
    };
    assert_eq!(eq.primary, qubitick_model::EQ_SYM);
    let qubitick_model::Expr::Apply(_norm, nargs) = &args[0] else {
        panic!("left of = must be the norm: {e:?}");
    };
    assert_eq!(nargs.len(), 1);
    let qubitick_model::Expr::Var(v) = &nargs[0] else {
        panic!("norm interior must be `a`: {e:?}");
    };
    assert_eq!(v, "a");
}

#[test]
fn prefix_binds_tighter_than_infix() {
    // `\neg a \wedge b` is `(\neg a) \wedge b`, not `\neg (a \wedge b)`.
    let e = qubitick_parse::parse_expr(r"\neg a \wedge b", &ctx()).unwrap();
    let qubitick_model::Expr::Apply(conj, args) = &e else {
        panic!("expected a conjunction, got {e:?}");
    };
    assert_eq!(conj.primary, 12);
    let qubitick_model::Expr::Apply(neg, nargs) = &args[0] else {
        panic!("left of \\wedge must be ¬a: {e:?}");
    };
    assert_eq!(neg.primary, 11);
    assert_eq!(nargs.len(), 1);
    assert!(matches!(nargs[0], qubitick_model::Expr::Var(ref v) if v == "a"));
}