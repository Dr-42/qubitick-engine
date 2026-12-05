//! The axiom rewrite-rule table used to justify proof-chain rows.
//!
//! A chain row `lhs = rhs` citing `[A1.1]` is justified by instantiating that
//! axiom's statement: `R.ax_k a b c`, where `k` is the statement's **cumulative**
//! index across the axiom chain (Document 5 §5.1/§5.2, §6.1) and `a b c` are the
//! values bound when the statement's left-hand side is matched against `lhs`.

use std::collections::HashMap;

use qubitick_model::{Expr, BinderKind};

/// One citable axiom statement.
#[derive(Debug, Clone)]
pub struct AxRule {
    /// The Lean head to apply — a class field `R.ax_<k>`, or the name of a
    /// declared (assumed) theorem. Unused for definitional rules.
    pub head: String,
    /// The statement as written, including its `∀` binder prefix.
    pub statement: Expr,
    /// A DEFINITION: the step is the definition's unfolding, closed by `Eq.refl`
    /// (Lean's kernel conversion), not by applying a class field.
    pub definitional: bool,
    /// A PROJECTION TAIL appended AFTER the applied arguments: a theorem leaf
    /// under a conjunction is reached as `((T_BT_0_1.1.1.1) a b).1.1.2` — the
    /// head holds the `∧`-path before the first `∀`, and this holds the path
    /// after the last one. Empty for axiom fields and bare theorems.
    pub post: String,
}

/// WHAT A CITATION NAMES, as a key: a statement of an axiom node, a definition, or a theorem.
///
/// A definition and a theorem are addressed by the TIER they are numbered in and the number
/// itself — `[D.BT.0.7]` and `[D.QB.0.7]` are two definitions, and a table keyed by the number
/// alone justified rows with whichever one the corpus walked first.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CiteKey {
    /// A statement of an axiom node, 1-based (`A1.1` is line 1).
    AxiomLine { node: u32, line: u32 },
    /// `[D.<tier>.<n>]`.
    Definition { tier: String, n: u32 },
    /// `[T.<tier>.<n>]`.
    Theorem { tier: String, n: u32 },
}

/// Citation → the statements it names.
#[derive(Debug, Clone, Default)]
pub struct RuleTable {
    /* ONE CITATION CAN NAME SEVERAL STATEMENTS. An axiom line and a theorem are one
       statement each; a DEFINITION whose `Sema:` is written as cases
       (`(\tau_0 \oplus b = b) \land ((^+ a) \oplus b = ^+ (a \oplus b))`) is one
       citation — `[D.n]` — over as many equations as the carrier has constructors. Keyed
       by citation, holding every statement the citation covers, so a row over the operator
       is justified by the case that matches it. */
    by_cite: HashMap<CiteKey, Vec<AxRule>>,
}

impl RuleTable {
    pub fn new() -> Self {
        RuleTable::default()
    }

    /// Register the statement at 1-based `line` of axiom `node`.
    pub fn insert(&mut self, node: u32, line: u32, global_index: usize, statement: Expr) {
        self.by_cite.entry(CiteKey::AxiomLine { node, line }).or_default().push(AxRule {
            head: format!("R.ax_{global_index}"),
            statement,
            definitional: false,
            post: String::new(),
        });
    }

    /// Register a definition's unfolding under the tier and number it is cited by —
    /// the `[D.<tier>.<n>]` a proof writes.
    pub fn insert_definition(&mut self, tier: &str, n: u32, statement: Expr) {
        /* APPENDED, not replaced: a case-defined operator registers one rule per section
           under the same `[D.n]`, and the row is justified by whichever case matches. */
        self.by_cite
            .entry(CiteKey::Definition {
                tier: tier.to_string(),
                n,
            })
            .or_default()
            .push(AxRule {
                head: String::new(),
                statement,
                definitional: true,
                post: String::new(),
            });
    }

    /// Register an ASSUMED theorem (cited by `[T.<tier>.<n>]` and declared by name in this
    /// module) under the tier and number it is cited by.
    /// Register an ASSUMED theorem (cited by `[T.<tier>.<n>]` and declared by name in this
    /// module) under the tier and number it is cited by. `post` is the LEAF's
    /// conjunction-projection tail (see [`AxRule::post`]).
    pub fn insert_theorem(
        &mut self,
        tier: &str,
        n: u32,
        head: String,
        statement: Expr,
        post: String,
    ) {
        self.by_cite
            .entry(CiteKey::Theorem {
                tier: tier.to_string(),
                n,
            })
            .or_default()
            .push(AxRule {
                head,
                statement,
                definitional: false,
                post,
            });
    }

    /// The FIRST statement a citation names. A definition may name several; use
    /// [`RuleTable::all`] where every one of them has to be tried.
    pub fn get(&self, key: &CiteKey) -> Option<AxRule> {
        let mut rules = self.all(key);
        if rules.is_empty() {
            None
        } else {
            Some(rules.remove(0))
        }
    }

    /// EVERY statement a citation names, in registration order.
    ///
    /// A citation that names NO tier (`[D.5]`) matches every tier that numbers a 5 — the same
    /// wildcard a resolution by number has, and the reason a flat corpus keeps working. The
    /// matches are ordered by tier so the answer does not depend on hash order.
    pub fn all(&self, key: &CiteKey) -> Vec<AxRule> {
        let exact: Vec<AxRule> = self.by_cite.get(key).cloned().unwrap_or_default();
        let (want_tier, n) = match key {
            CiteKey::Definition { tier, n } | CiteKey::Theorem { tier, n } => (tier, *n),
            CiteKey::AxiomLine { .. } => return exact,
        };
        let mut hits: Vec<(&String, &Vec<AxRule>)> = Vec::new();
        if !want_tier.is_empty() {
            // A TIERED cite covers only the cited node and the SUB-NODES under
            // it (`D.BT.0.4` -> `D.BT.0.4.2`, the block precedent).
            hits.extend(self.by_cite.iter().filter_map(|(k, v)| match k {
                CiteKey::Definition { tier, n: on } if key_is_definition(key)
                    && division_prefix(want_tier, n, tier, *on) => Some((tier, v)),
                CiteKey::Theorem { tier, n: on } if key_is_theorem(key)
                    && division_prefix(want_tier, n, tier, *on) => Some((tier, v)),
                _ => None,
            }));
        } else {
            hits.extend(self.by_cite.iter().filter_map(|(k, v)| match k {
                CiteKey::Definition { tier, n: other } if *other == n && key_is_definition(key) => {
                    Some((tier, v))
                }
                CiteKey::Theorem { tier, n: other } if *other == n && key_is_theorem(key) => {
                    Some((tier, v))
                }
                _ => None,
            }));
        }
        hits.sort_by(|a, b| a.0.cmp(b.0));
        let mut out = exact;
        for (_, v) in hits {
            for r in v {
                if !out
                    .iter()
                    .any(|o| format!("{:?}", o.statement) == format!("{:?}", r.statement))
                {
                    out.push(r.clone());
                }
            }
        }
        out
    }


    /// EVERY axiom-leaf rule, for the ambient context: a row that cites an
    /// axiom line may also step with the OTHER axioms' equations — the axioms
    /// are the theory's ambient assumptions, and the corpus cites the relevant
    /// construction (`A3.1`, `A5.1`) while the ring algebra stays implicit.
    pub fn axiom_ambient(&self) -> Vec<AxRule> {
        let mut out: Vec<AxRule> = Vec::new();
        for (k, v) in &self.by_cite {
            if let CiteKey::AxiomLine { .. } = k {
                out.extend(v.iter().cloned());
            }
        }
        out
    }

    /// THE FULL AMBIENT: the axiom leaves plus the THEOREM leaves. A row that
    /// cites an axiom line may also step with the corpus's theorems — the
    /// \(`ℛ ∩ 𝔏` = `𝔏 ∩ ℛ`\) swap under `[A3.1, D.BT.0.4]` is T.BT.0.1's
    /// commutativity conjunct, which the row does not cite but the corpus means.
    pub fn ambient(&self) -> Vec<AxRule> {
        let mut out: Vec<AxRule> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for (k, v) in &self.by_cite {
            if matches!(k, CiteKey::AxiomLine { .. } | CiteKey::Theorem { .. }) {
                for r in v {
                    let key = format!("{:?}", r.statement);
                    if !seen.contains(&key) {
                        seen.push(key);
                        out.push(r.clone());
                    }
                }
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.by_cite.is_empty()
    }
}

/// Strip an axiom statement's `∀` binder prefix.
///
/// Returns the bound variable names (outermost group first, in order) and the
/// body the statement asserts.
pub fn strip_binders(e: &Expr) -> (Vec<String>, Expr) {
    let mut vars = Vec::new();
    let mut cur = e.clone();
    loop {
        let next = match cur {
            Expr::Binder(BinderKind::Forall, binders, body) => {
                for b in binders {
                    vars.extend(b.vars.iter().cloned());
                }
                *body
            }
            other => return (vars, other),
        };
        cur = next;
    }
}


/// Whether a cited division `(tier, n)` covers a node's division — THE BLOCK
/// PRECEDENT: the corpus cites `D.BT.0.4` for a definition block whose glyphs
/// live in sub-numbered nodes (`D.BT.0.4.2`), so a cite covers its own node and
/// every node under it. An exact cite (`A3.1`, `D.BT.0.7`) matches only itself;
/// a flat cite (`[D.5]`) matches by number, as a flat corpus writes it.
pub fn division_prefix(tier: &str, n: u32, key_tier: &str, key_n: u32) -> bool {
    if tier.is_empty() {
        // Flat cite: the node's own number (the LAST segment).
        return n == key_n;
    }
    let full = format!("{key_tier}.{key_n}");
    let prefix = format!("{tier}.{n}");
    full == prefix || full.strip_prefix(&prefix).is_some_and(|tail| tail.starts_with('.'))
}

/// Whether a key names a definition (the empty-tier wildcard only gathers same-kind entries).
fn key_is_definition(key: &CiteKey) -> bool {
    matches!(key, CiteKey::Definition { .. })
}

/// The equation LEAVES of a statement: every kernel equality reachable through
/// the conjunction/binder structure, in order. A conjunctive axiom or theorem is
/// several laws on one line, and a chain row citing the line may rewrite with ANY
/// of them — and with several in sequence (`(a \cap a) \Delta (a \cap a) =
/// \emptyset` needs `a \cap a = a` THEN `a \Delta a = \emptyset`).
pub fn equation_leaves(ctx: &qubitick_ctx::Ctx, e: &qubitick_model::Expr) -> Vec<qubitick_model::Expr> {
    use qubitick_model::Expr as E;
    match e {
        E::Binder(_, binders, body) => {
            let mut out = equation_leaves(ctx, body);
            for leaf in out.iter_mut() {
                *leaf = E::Binder(
                    qubitick_model::BinderKind::Forall,
                    binders.clone(),
                    Box::new(leaf.clone()),
                );
            }
            out
        }
        E::Apply(h, args) if h.primary == qubitick_model::EQ_SYM && args.len() == 2 => {
            // A bare-VARIABLE left side is a claim, not a law: `^+(t) = ^+(s)
            // \implies t = s` and `\forall P : \mathfrak E, P \subseteq \tau
            // \implies (... = \tau)` (both in A.3) would license `t \to s` /
            // `P \to \tau` everywhere — a renaming rule that flooded the
            // justifier's frontier. An equation over an OPERATOR is a law.
            if matches!(args[0], E::Var(_)) {
                Vec::new()
            } else {
                vec![e.clone()]
            }
        }
        E::Apply(h, args) if args.len() == 2 && is_implication(ctx, h.primary) => {
            equation_leaves(ctx, &args[1])
        }
        // A DISJUNCTION of equations is a claim, not a law: `e \cap \mathfrak L
        // = e \vee e \cap \mathfrak L = \emptyset` (A.5) and the `\implies`-
        // consequent `x = \emptyset \vee x = e` (A.1) must not license either
        // side unconditionally — `x \to \emptyset` turned every subterm into
        // the empty element and the justifier's frontier died in one step.
        E::Apply(h, args) if args.len() == 2 && is_disjunction(ctx, h.primary) => Vec::new(),
        E::Apply(_, args) if args.len() == 2 => {
            let mut out = equation_leaves(ctx, &args[0]);
            out.extend(equation_leaves(ctx, &args[1]));
            out
        }
        _ => Vec::new(),
    }
}

/// Whether the glyph tex is one of the implication spellings the corpus writes
/// (`\implies`, `\Rightarrow`, `\longrightarrow`). Matched by tex, not id: the
/// same glyph may resolve to different ids across regenerations.
fn is_implication(ctx: &qubitick_ctx::Ctx, id: u32) -> bool {
    ctx.by_id(id as i64).is_some_and(|r| {
        matches!(r.tex.as_str(), r"\implies" | r"\Rightarrow" | r"\longrightarrow")
    })
}

/// Whether the glyph tex is one of the disjunction spellings the corpus writes
/// (`\vee`, `\lor`). Matched by tex, not id.
fn is_disjunction(ctx: &qubitick_ctx::Ctx, id: u32) -> bool {
    ctx.by_id(id as i64)
        .is_some_and(|r| matches!(r.tex.as_str(), r"\vee" | r"\lor"))
}

/// Register a theorem under its citation: ONE rule per equation leaf of its
/// statement — a conjunctive theorem is several laws on one line, like an axiom
/// statement — each headed by the lemma name plus the `∧`-projection path that
/// reaches it (`T_BT_0_1.1.1.1` with post `.1.1.2` for `a ∩ b = b ∩ a`). The same
/// split `cite_rules` makes, or the emit's justifier could never apply any law
/// the theorem states. A leaf the projections cannot reach (under an
/// implication) is left unregistered — no honest term exists for it.
pub fn register_theorem_leaves(
    ctx: &qubitick_ctx::Ctx,
    table: &mut RuleTable,
    tier: &str,
    n: u32,
    lemma: &str,
    stmt: &Expr,
) {
    let leaves = equation_leaves(ctx, stmt);
    if leaves.is_empty() {
        table.insert_theorem(tier, n, lemma.to_string(), stmt.clone(), String::new());
        return;
    }
    // ONLY a real conjunction offers the `.1`/`.2` projections: a leaf under an
    // implication or another operator has no term reachable this way, so its
    // rule is not registered (an assumed implication would need its premise).
    let is_and = |id: u32| {
        ctx.by_id(id as i64)
            .is_some_and(|r| matches!(r.tex.as_str(), r"\wedge" | r"\land"))
    };
    for leaf in leaves {
        let Some((pre, post)) = theorem_leaf_path(stmt, &leaf, &is_and) else {
            continue;
        };
        let head = if pre.is_empty() {
            lemma.to_string()
        } else {
            format!("{lemma}{pre}")
        };
        table.insert_theorem(tier, n, head, leaf, post);
    }
}

/// Whether a key names a theorem.
fn key_is_theorem(key: &CiteKey) -> bool {
    matches!(key, CiteKey::Theorem { .. })
}

/// The leaf equations a GROUND CLASS FIELD may carry, with any CONDITIONAL
/// structure preserved.
///
/// This is `equation_leaves` for a different job. A rewrite ROW needs the bare
/// equation it rewrites, so `equation_leaves` descends an implication to its
/// consequent. A class FIELD is asserted UNCONDITIONALLY, so the same descent
/// turns a conditional into a global law: A.1 writes
/// `e != e_p \\implies e \\cap e_p = \\emptyset`, and emitting the consequent
/// alone gave the ground `ax_9 : forall e e_p, e ∩ e_p = empty`. That field plus
/// `ax_6 : a ∩ a = a` proves `\\\\mathcal{K} = \\emptyset` inside the generated
/// `Qubitick.HL`, so the ground entails False and every theorem over it is
/// vacuously true — measured, and the reason this function exists.
///
/// A disjunction is still skipped: `x = empty \\vee x = e` licenses neither side.
fn field_leaves(
    ctx: &qubitick_ctx::Ctx,
    e: &qubitick_model::Expr,
) -> Vec<qubitick_model::Expr> {
    use qubitick_model::Expr as E;
    match e {
        E::Binder(_, binders, body) => {
            let mut out = field_leaves(ctx, body);
            for leaf in out.iter_mut() {
                *leaf = E::Binder(
                    qubitick_model::BinderKind::Forall,
                    binders.clone(),
                    Box::new(leaf.clone()),
                );
            }
            out
        }
        // A CONDITIONAL IS A FIELD IN ITS OWN RIGHT. It must be recognised here,
        // BEFORE the generic binary arm below descends into its two sides:
        // `e != e_p \\implies e ∩ e_p = empty` has a consequent that is a law, and
        // descending would carry the consequent alone (the antecedent-dropped
        // injection) instead of the conditional the axiom actually states.
        E::Apply(h, args) if h.primary == qubitick_model::EQ_SYM && args.len() == 2 => {
            if matches!(args[0], E::Var(_)) { Vec::new() } else { vec![e.clone()] }
        }
        // An implication KEEPS ITS ANTECEDENT here: the field asserts the
        // conditional itself, not its consequent alone.
        E::Apply(h, args) if args.len() == 2 && is_implication(ctx, h.primary) => {
            vec![e.clone()]
        }
        E::Apply(h, args) if args.len() == 2 && is_disjunction(ctx, h.primary) => Vec::new(),
        E::Apply(_, args) if args.len() == 2 => {
            let mut out = field_leaves(ctx, &args[0]);
            out.extend(field_leaves(ctx, &args[1]));
            out
        }
        _ => Vec::new(),
    }
}

/// The statement itself when it is a CONDITIONAL whose consequent is `leaf`.
///
/// A ground class field is asserted UNCONDITIONALLY, so a leaf reached by
/// descending an implication must carry the implication with it. A.1 writes
/// `e != e_p \\implies e \\cap e_p = \\emptyset`; emitting the consequent alone
/// turned that into a global absorption law, and `ax_6 (e \\cap e = e)` plus it
/// proves `\\\\mathcal{K} = \\emptyset` inside the generated `Qubitick.HL` — a
/// ground that entails False makes every theorem over it vacuously true.
fn as_conditional_consequent(
    ctx: &qubitick_ctx::Ctx,
    statement: &qubitick_model::Expr,
    leaf: &qubitick_model::Expr,
) -> Option<qubitick_model::Expr> {
    use qubitick_model::Expr as E;
    // Peel any binder groups, re-wrapping them around the conditional.
    let (binders, body) = match statement {
        E::Binder(_, binders, body) => (Some(binders.clone()), body.as_ref()),
        other => (None, other),
    };
    let E::Apply(h, args) = body else { return None };
    if args.len() != 2 || !is_implication(ctx, h.primary) || &args[1] != leaf {
        return None;
    }
    let cond = body.clone();
    Some(match binders {
        Some(b) => E::Binder(qubitick_model::BinderKind::Forall, b, Box::new(cond)),
        None => cond,
    })
}

/// THE EQUATION LEAVES OF AN AXIOM STATEMENT THAT A CLASS FIELD MAY CARRY.
///
/// Both sides of the ax-field contract use this exact enumeration: the ground
/// declares `ax_<k>` per leaf (cumulative across the axiom chain) and the
/// justifier's table registers the leaf under the same index — the same filter
/// and order, or an emitted `R.ax_<k> …` application names the wrong field.
/// The filter is `equation_rule`'s: an equality whose left side is an operator
/// (a bare-variable left side is a claim, not a law) and whose sides differ.
pub fn axiom_eq_leaves(
    ctx: &qubitick_ctx::Ctx,
    statement: &qubitick_model::Expr,
) -> Vec<qubitick_model::Expr> {
    let mut out = Vec::new();
    for leaf in field_leaves(ctx, statement) {
        // A CONDITIONAL LAW IS A FIELD IN ITS OWN RIGHT. The corpus states
        // `e != e_p \\implies e ∩ e_p = empty` (A.1) and a class field must carry
        // that whole conditional: recording only the consequent is the
        // antecedent-dropped injection, and it strengthens the axiom into a
        // falsehood (ax_9 alone proves `K = empty`, hence `False`).
        // THE RING-CELL RULING, APPLIED. The ground's class body can only type
        // the ring cell: `Δ`, `∩`, `∅`, `𝒦`, the carriers and the bound
        // identifiers. Any other vocabulary in a field would apply a
        // polymorphic stub operator whose carrier cannot be inferred inside the
        // class body, and Lean answers `CoeFun`. `ring_cell_only` states that
        // floor and this is its call site — without one it was a doc comment
        // asserting a ruling nothing enforced.
        if (is_field_law(&leaf) && !field_has_odd_symbols(ctx, &leaf)
            || is_conditional_law(ctx, &leaf))
            && ring_cell_only(ctx, &leaf)
        {
            out.push(leaf);
        } else if std::env::var("QB_DEBUG_ROWS").is_ok() {
            eprintln!("  AXREJECT :: {}", qubitick_lean::render(&leaf, &|x| x.to_string()));
        }
    }
    out
}

/// A field is written in the ground's own vocabulary: every symbol it names must
/// be a stub field the prelude declares (`𝔏`, `tick`, `ℛ`, …), the ring cell, or
/// the carriers. The `|𝔼|`/`⟨𝔼⟩_Δ`/`ℵ₀` shapes name things no stub carries —
/// and a bare nullary equation is a definitional fact, not a law — so those
/// leaves are left out of both the class and the rule table.
fn field_has_odd_symbols(ctx: &qubitick_ctx::Ctx, leaf: &qubitick_model::Expr) -> bool {
    use qubitick_model::Expr as E;
    fn idents(e: &E, out: &mut Vec<u32>) {
        match e {
            E::Sym(s) => out.push(s.primary),
            E::Apply(h, args) => {
                out.push(h.primary);
                for a in args {
                    idents(a, out);
                }
            }
            E::Binder(_, bs, b) => {
                for bd in bs {
                    idents(&bd.ty, out);
                }
                idents(b, out);
            }
            E::Bracket(_, els) | E::Set(els) | E::Vector(els) => {
                for a in els {
                    idents(a, out);
                }
            }
            E::Recursor(s, cases) => {
                idents(s, out);
                for (_, b) in cases {
                    idents(b, out);
                }
            }
            E::Matrix(rows) => {
                for r in rows {
                    for x in r {
                        idents(x, out);
                    }
                }
            }
            E::Var(_) => {}
        }
    }
    let mut ids = Vec::new();
    idents(leaf, &mut ids);
    for id in ids {
        if id == qubitick_model::EQ_SYM || id >= 1_000_000_000 {
            continue; // the `=`, and the emitter's `_fn` variants of declared glyphs
        }
        let tex = ctx.by_id(i64::from(id)).map(|r| r.tex.as_str());
        let odd = matches!(
            tex,
            Some(
                r"|" | r"\langle_{\Delta}" | r"\aleph_0" | r"\mathfrak{E}_{<\omega}"
                    | r"\mathbb{E}_{<\omega}" | r"\tau_0" | r"\infty_{\mathfrak{E}}"
                    // Newly parseable axiom statements (A_A_2's
                    // `C(p,q) = 1 \cdot \mathfrak q` with its constraint sort,
                    // A_A_6's collection) name corpus ATOM stubs whose shapes
                    // the ground's stub fields do not carry (`\in` renders a
                    // nullary `in_`, `\setminus`/`\times` bare, `C_{\mathfrak
                    // q}` with the letter-head atom): the class body cannot
                    // type them, so the leaf stays out of the ground.
                    | r"\in" | r"\setminus" | r"\times" | r"C_{\mathfrak{q}}"
                    | r"\mathcal{U}_\odot" | r"\mathfrak{L}_\odot"
            )
        );
        if odd {
            return true;
        }
    }
    false
}

/// Whether a leaf speaks ONLY the ring cell — `Δ`, `∩`, `∅`, `𝒦`, the carriers
/// `𝔈`/`𝔼` and the bound identifiers — the vocabulary the class body can type.
///
/// conversion.md's floor: only the ring operations, the top and the formations
/// are primitive. Everything else is Sema-constructed, and a class field for it
/// would apply the polymorphic stub operators (`𝔏 (tick t)`) whose `α` cannot
/// be inferred inside the class body — Lean answers `CoeFun`. Both sides of the
/// ax-field contract (the ground and the rule table) enumerate through this
/// filter, so the indices stay aligned.
pub fn ring_cell_only(ctx: &qubitick_ctx::Ctx, leaf: &qubitick_model::Expr) -> bool {
    use qubitick_model::Expr as E;
    fn idents(e: &E, out: &mut Vec<u32>) {
        match e {
            E::Sym(s) => out.push(s.primary),
            E::Apply(h, args) => {
                out.push(h.primary);
                for a in args {
                    idents(a, out);
                }
            }
            E::Binder(_, bs, b) => {
                for bd in bs {
                    idents(&bd.ty, out);
                }
                idents(b, out);
            }
            E::Bracket(_, els) | E::Set(els) | E::Vector(els) => {
                for a in els {
                    idents(a, out);
                }
            }
            E::Recursor(s, cases) => {
                idents(s, out);
                for (_, b) in cases {
                    idents(b, out);
                }
            }
            E::Matrix(rows) => {
                for r in rows {
                    for x in r {
                        idents(x, out);
                    }
                }
            }
            E::Var(_) => {}
        }
    }
    let mut ids = Vec::new();
    idents(leaf, &mut ids);
    let mut bad: Vec<String> = Vec::new();
    for id in ids {
        if id == qubitick_model::EQ_SYM {
            continue; // the `=` the law itself is written with
        }
        let tex = ctx
            .by_id(i64::from(id))
            .map(|r| r.tex.as_str())
            // The emitter's dual-use split rewrites an APPLIED glyph to its
            // `_fn` variant (Δ_fn = Δ + FN_OFFSET), which is no symbol of the
            // corpus; the field it names is still the ring cell's.
            .or_else(|| {
                (id >= 1_000_000_000)
                    .then(|| ctx.by_id(i64::from(id - 1_000_000_000)))
                    .flatten()
                    .map(|r| r.tex.as_str())
            });
        if std::env::var("QB_DEBUG_ROWS").is_ok() {
            bad.push(format!("{id}={tex:?}"));
        }
        // The floor is the ground's OWN vocabulary: the ring cell (Δ, ∩, ∅,
        // 𝒦 and the carriers) plus every glyph the corpus DECLARED, because a
        // declared glyph is a stub field the prelude carries a field for. What
        // is excluded is only vocabulary nobody declared — the `|𝔼|` /
        // `⟨𝔼⟩_Δ` / `ℵ₀` / `\in` / `\setminus` shapes a class body cannot type.
        // MEASURED: restricting this to the eight ring-cell literals alone dropped
        // A.3's four 𝔏/tick/ℛ laws from the ground — the opposite of the ruling,
        // because those ARE stub fields the prelude declares.
        let ok = tex.is_some_and(|t| {
            matches!(
                t,
                r"\Delta" | r"\cap" | r"\emptyset" | r"\varnothing" | r"\mathcal{K}"
                    | r"\mathbb{E}" | r"\mathfrak{E}" | r"\mathbb{E}_{<\omega}"
                    | r"\mathfrak{E}_{<\omega}"
            ) || ctx.is_declared(t)
        });
        if !ok {
            if std::env::var("QB_DEBUG_ROWS").is_ok() {
                eprintln!("axleaf ring-fail texs {:?}", bad);
            }
            return false;
        }
    }
    true
}

/// Whether a statement is a field-carrying equation (operator left side, sides
/// distinct) — the predicate the ground and the table share.
pub fn is_field_law(leaf: &qubitick_model::Expr) -> bool {
    use qubitick_model::Expr as E;
    let (_vars, body) = strip_binders(leaf);
    let E::Apply(head, args) = &body else { return false };
    if head.primary != qubitick_model::EQ_SYM || args.len() != 2 {
        return false;
    }
    if matches!(args[0], E::Var(_)) {
        return false; // a bare-variable left side is a claim, not a law
    }
    if expr_has_set(leaf) {
        return false; // set-builder / matrix machinery: no ground field can carry it yet
    }
    !qubitick_pattern::expr_norm_eq(&args[0], &args[1])
}

/// Whether a leaf is a CONDITIONAL LAW: an implication whose consequent is a
/// field law.
///
/// A ground class field asserts its statement unconditionally, so
/// `e != e_p \\implies e \\cap e_p = \\emptyset` (A.1) may be carried as a field,
/// but `x = \\emptyset \\vee x = e` (the same axiom) may not: a disjunction of
/// equations licenses neither side. The consequent is checked with the same
/// filter the unconditional path uses, so a conditional over a claim
/// (`P \\subseteq \\tau \\implies ...`) is still refused.
fn is_conditional_law(
    ctx: &qubitick_ctx::Ctx,
    leaf: &qubitick_model::Expr,
) -> bool {
    use qubitick_model::Expr as E;
    let (_vars, body) = strip_binders(leaf);
    let E::Apply(h, args) = body else { return false };
    if args.len() != 2 || !is_implication(ctx, h.primary) {
        return false;
    }
    // The consequent may be a single law or a CONJUNCTION of laws: A.1 states
    // `e != e_p \\implies e ∩ e_p = empty` as the last conjunct of a larger
    // conjunction, and the parser associates that conjunction so the implication
    // sits above one or more `∧` layers rather than above a lone equation.
    let mut laws: Vec<&qubitick_model::Expr> = Vec::new();
    collect_conjunct_laws(ctx, &args[1], &mut laws);
    if laws.is_empty() {
        return false;
    }
    // Every conjunct must be a law, so the conditional cannot smuggle a claim in
    // beside its equations.
    if !laws.iter().all(|l| is_field_law(l) && !field_has_odd_symbols(ctx, l)) {
        return false;
    }
    true
}

/// Collect the equations that a conditional consequent asserts, flattening
/// conjunctions. A non-conjunction is pushed as itself so the caller can test
/// whether it is a law.
fn collect_conjunct_laws<'a>(
    ctx: &qubitick_ctx::Ctx,
    e: &'a qubitick_model::Expr,
    out: &mut Vec<&'a qubitick_model::Expr>,
) {
    use qubitick_model::Expr as E;
    if let E::Apply(h, args) = e {
        // THE SEPARATOR IS THE CORPUS'S, NOT THE ENGINE'S. `collect_conjunct_laws`
        // splits a law into its conjunction halves, so what counts as the
        // conjunction is a fact about the CORPUS (a glyph declared with the
        // `Connective` facet) — the engine's own alphabet knows only `=`, the iff,
        // the arrows and the binders (qubitick_model::format), and naming a
        // corpus glyph in production code made the engine assert a meaning no
        // declaration gave (no_glyph_names enforces exactly that).
        let is_conj = args.len() == 2
            && ctx
                .by_id(h.primary as i64)
                .is_some_and(|r| {
                    // The linking iff is the declaration format's own token, and
                    // `iff` is a conjunct's shape only when the corpus declared
                    // it as one — never the format's linker.
                    ctx.has_facet(&r.tex, qubitick_model::corpus::Facet::Connective)
                        && !qubitick_model::format::is_iff(&r.tex)
                });
        if is_conj {
            collect_conjunct_laws(ctx, &args[0], out);
            collect_conjunct_laws(ctx, &args[1], out);
            return;
        }
    }
    out.push(e);
}

/// Whether an expression contains a set / bracket / matrix / vector literal — a
/// class field cannot carry those until the corpus's set machinery lands, and
/// BOTH sides of the ax-field contract (the ground and the rule table) must
/// agree on which leaves are fields.
fn expr_has_set(e: &qubitick_model::Expr) -> bool {
    use qubitick_model::Expr as E;
    match e {
        E::Set(_) | E::Bracket(_, _) | E::Matrix(_) | E::Vector(_) => true,
        E::Apply(_, args) => args.iter().any(expr_has_set),
        E::Binder(_, bs, body) => {
            bs.iter().any(|b| expr_has_set(&b.ty)) || expr_has_set(body)
        }
        E::Recursor(s, cases) => expr_has_set(s) || cases.iter().any(|(_, b)| expr_has_set(b)),
        _ => false,
    }
}

/// THE TERM PATH FROM A THEOREM'S DECLARED STATEMENT TO ONE OF ITS EQUATION
/// LEAVES, as a Lean projection chain with the leaf's `∀`-applications between
/// the two halves: `T_BT_0_1.1.1.1 a b).1.1.2` proves `a ∩ b = b ∩ a` from the
/// assumed conjunction `∧ (∧ (∧ (∀ a b, ∧ …) _) _) _`.
///
/// Returns `(pre, post)` — `pre` is the `∧`-path before the first `∀`, `post`
/// the path after the last one, so a call site renders `((lemma{pre}) args){post}`.
/// Returns `None` when the leaf is not reachable by `∧`- and `∀`-navigation
/// alone: a leaf under an implication or disjunction has no term this engine can
/// build (applying the assumed implication would need a proof of its premise).
pub fn theorem_leaf_path(
    stmt: &Expr,
    leaf: &Expr,
    is_and: &dyn Fn(u32) -> bool,
) -> Option<(String, String)> {
    let (_vars, want) = strip_binders(leaf);
    let mut pre = String::new();
    let mut post = String::new();
    let mut seen_binder = false;
    let mut cur = stmt.clone();
    loop {
        if qubitick_pattern::expr_norm_eq(&cur, &want) {
            return Some((pre, post));
        }
        match &cur {
            Expr::Binder(_, binders, body) => {
                // The `∀` arguments of the leaf are applied HERE — between the
                // two projection halves. Only one binder group is representable
                // in `(lemma{pre} args){post}`; a leaf whose path interleaves
                // binders and conjunctions is left unregistered.
                if seen_binder {
                    return None;
                }
                seen_binder = true;
                cur = (**body).clone();
            }
            Expr::Apply(h, args) if args.len() == 2 && is_and(h.primary) => {
                let target = if contains_leaf(&args[0], &want) { 0 } else { 1 };
                (if seen_binder { &mut post } else { &mut pre })
                    .push_str(if target == 0 { ".1" } else { ".2" });
                cur = args[target].clone();
            }
            _ => return None,
        }
    }
}

/// Whether `leaf` occurs in `e` (as the whole expression or a proper subterm).
fn contains_leaf(e: &Expr, leaf: &Expr) -> bool {
    if qubitick_pattern::expr_norm_eq(e, leaf) {
        return true;
    }
    e.children().iter().any(|c| contains_leaf(c, leaf))
}
