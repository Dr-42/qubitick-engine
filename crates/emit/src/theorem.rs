//! Theorem emission (CodeArch §5.11, Document 5 §5.7/§6.3).

use anyhow::Result;
use qubitick_ctx::Ctx;
use qubitick_model::corpus::Facet;
use qubitick_model::{AtomicComposite, EQ_SYM, Expr, Theorem};
/// Supply each ground field's carrier positionally, the way the ground itself does.
///
/// A ground field is declared over an IMPLICIT carrier (`{α : Sort 1} → α → α`), and
/// the resolver writes a sort glyph as `Prop`, so a statement that applies such a field
/// contains text like `R.cong Prop (R.mathbb_N)`. That is not a well-formed use: the
/// carrier binds implicitly, so `Prop` there is read as a VALUE argument and Lean
/// rejects the statement. The at-sign supplies the carrier to the implicit binder:
///
///   @R.cong Prop Prop (..) (..)     -- two carriers, as `cong` declares
///   @R.tick Prop (..)               -- one carrier
///
/// The count is per field, because `cong`, `cong_fn` and `comm` are the only fields of
/// this ground that declare two carriers; every other field declares one.
///
/// A name is matched WHOLE, and the at-sign goes before the whole qualified name:
/// `@R.cong`, never `R.@cong` and never `@R.`, and never on a longer name that merely
/// starts with one.
fn pin_carrier_arguments(text: &str, names: &[String]) -> String {
    // The instance-qualified spelling first: a field reached through the instance is
    // written `R.cong`, and the name list carries the bare `cong`, so both spellings
    // are tried and the longer one is applied first.
    let mut spellings: Vec<String> = Vec::new();
    for n in names {
        spellings.push(format!("R.{n}"));
    }
    spellings.extend(names.iter().cloned());
    spellings.sort_by_key(|s| std::cmp::Reverse(s.len()));

    // THE THREE FIELDS THAT DECLARE TWO CARRIERS, named from the ground:
    //   cong     : {α₁ : Sort 1} → {α₂ : Sort 1} → α₁ → α₂ → Prop
    //   cong_fn  : {α₁ : Sort 1} → {α₂ : Sort 1} → α₁ → α₂ → Prop
    //   comm     : {a : Sort 1} → {b : Sort 1} → a → b → Prop
    // Every other field of the ground declares one; the seven that declare none never
    // reach here, because they have no carrier in their signature to write.
    const TWO_CARRIER: [&str; 3] = ["cong", "cong_fn", "comm"];

    let mut out = text.to_string();
    for s in &spellings {
        // A bare spelling must not fire on a name that is already qualified: `cong`
        // inside `R.cong` is the same field, and the qualified spelling has already
        // rewritten it, so matching again would write `@@R.cong`.
        let qualified = s.starts_with("R.");
        let bare_name = s.strip_prefix("R.").unwrap_or(s);
        let carriers = if TWO_CARRIER.contains(&bare_name) { 2 } else { 1 };
        /* ONE EXTRA `Prop` PER CARRIER, and the at-sign before the whole qualified
         * name — `@R.cong Prop Prop`, never `R.@cong`. The rewrite is done on a fresh
         * string because each fix lengthens the text and the offsets move. */
        let mut hits: Vec<usize> = Vec::new();
        for (i, _) in out.match_indices(s.as_str()) {
            let before = i.checked_sub(1).map(|k| out.as_bytes()[k] as char);
            let before_ok = match before {
                None => true,
                Some(c) => !continues_ident(c) && (qualified || c != '.'),
            };
            // ALREADY DONE. The pin renders a bare field as `@R.tick Prop`, which
            // this same rewrite would otherwise see as a field followed by a carrier
            // and prefix a SECOND time, giving `@@R.tick Prop`. The at-sign in front
            // is the pin's own mark, so a hit that already carries one is skipped.
            let already = i > 0 && out.as_bytes()[i - 1] == b'@';
            if already {
                continue;
            }
            let after = i + s.len();
            let after_ok = after >= out.len() || !continues_ident(out.as_bytes()[after] as char);
            // The rewrite applies where a carrier argument follows. That is either a
            // resolver-written `Prop` (a field applied to a sort glyph) or a pinned
            // argument the renderer already wrote (`@R.tau Prop`), because the
            // enclosing head needs its own at-sign in both cases.
            let follows = out[after..].starts_with(" Prop") || out[after..].starts_with(" @");
            if before_ok && after_ok && follows {
                hits.push(i);
            }
        }
        for i in hits.into_iter().rev() {
            // Replace the single already-present `Prop` with one per carrier, and
            // prefix the at-sign at the start of the qualified name. When the
            // following argument is already pinned there is no `Prop` to widen, and
            // the carriers are inserted in front of it instead.
            let after = i + s.len();
            let prop = " Prop";
            if out[after..].starts_with(" @") {
                let mut carriers_text = String::new();
                for k in 0..carriers {
                    carriers_text.push_str(" Prop");
                    let _ = k;
                }
                out.insert_str(after, &carriers_text);
            } else if out[after..].starts_with(prop) {
                let mut carriers_text = String::new();
                for k in 0..carriers {
                    if k > 0 {
                        carriers_text.push(' ');
                    }
                    carriers_text.push_str("Prop");
                }
                out.replace_range(after..after + prop.len(), &format!(" {carriers_text}"));
            }
            out.insert(i, '\u{40}');
        }
    }
    out
}

/// A character that continues a Lean identifier.
///
/// A dot does NOT continue one here: `R.cong` is how the instance-qualified field is
/// written, and the name the caller holds is the bare `cong`, so treating the dot as
/// part of the identifier would make every qualified use unmatchable.
fn continues_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '\u{27}'
}
/// The idents an expression uses WITHOUT binding them.
///
/// A corpus theorem may state its parameters free (`T.BT.61`'s statement is just an
/// equation in `a b c d`), so nothing in the statement says they exist. Everything
/// a binder introduces — at any depth, including the `∀` a statement does carry —
/// is excluded.
pub(crate) fn free_idents(e: &Expr) -> Vec<String> {
    fn go(e: &Expr, bound: &mut Vec<String>, out: &mut Vec<String>) {
        match e {
            Expr::Sym(_) => {}
            Expr::Var(v) => {
                // `True` is the ENGINE's trivial binder body (`\exists! \sup S
                // \in \mathbb R` reads as `∃! … , True`), never a corpus var;
                // a free-var abstraction must not generalize it.
                if v != "True" && !bound.contains(v) && !out.contains(v) {
                    out.push(v.clone());
                }
            }
            Expr::Apply(_, args) | Expr::Bracket(_, args) | Expr::Vector(args)
            | Expr::Set(args) => {
                for a in args {
                    go(a, bound, out);
                }
            }
            Expr::Binder(_, bs, body) => {
                for b in bs {
                    go(&b.ty, bound, out);
                }
                let mut pushed = 0usize;
                for b in bs {
                    for v in &b.vars {
                        if !bound.contains(v) {
                            bound.push(v.clone());
                            pushed += 1;
                        }
                    }
                }
                go(body, bound, out);
                for _ in 0..pushed {
                    bound.pop();
                }
            }
            Expr::Recursor(sc, cases) => {
                go(sc, bound, out);
                for (_, b) in cases {
                    go(b, bound, out);
                }
            }
            Expr::Matrix(rows) => {
                for r in rows {
                    for c in r {
                        go(c, bound, out);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    go(e, &mut Vec::new(), &mut out);
    out
}

/// The sort a free ident is read at, taken from the operator that applies it.
///
/// `a` in `a +_{\mathbb{Z}} b` is a `\mathbb{Z}` element because `+_{\mathbb{Z}}`
/// is; an ident no Z/τ operator applies stays the carrier. This is the same rule
/// that types the assumed lemmas a citing module declares, so a theorem and the
/// lemmas quoting it agree.
pub(crate) fn free_var_sort(
    ctx: &Ctx,
    e: &Expr,
    v: &str,
    fn_names: &std::collections::HashMap<u32, String>,
) -> String {
    fn walk(
        ctx: &Ctx,
        e: &Expr,
        v: &str,
        resolver: &impl Fn(u32) -> String,
    ) -> Option<String> {
        match e {
            Expr::Apply(h, args) => {
                if args.iter().any(|a| matches!(a, Expr::Var(x) if x == v)) {
                    // Which single carrier this operator belongs to comes from the
                    // corpus: the declared sort whose generated name the operator's
                    // own name is built on. No sort is named here.
                    let n = resolver(h.primary);
                    if let Some(sort) = ctx
                        .declared_sorts()
                        .find(|s| !s.lean_name.is_empty() && n.contains(&s.lean_name))
                    {
                        return Some(sort.lean_name.clone());
                    }
                }
                args.iter().find_map(|a| walk(ctx, a, v, resolver))
            }
            Expr::Binder(_, bs, b) => {
                if bs.iter().any(|bd| bd.vars.iter().any(|x| x == v)) {
                    None
                } else {
                    walk(ctx, b, v, resolver)
                }
            }
            Expr::Bracket(_, els) => els.iter().find_map(|a| walk(ctx, a, v, resolver)),
            Expr::Recursor(sc, cases) => walk(ctx, sc, v, resolver)
                .or_else(|| cases.iter().find_map(|(_, b)| walk(ctx, b, v, resolver))),
            Expr::Matrix(rows) => rows
                .iter()
                .find_map(|r| r.iter().find_map(|x| walk(ctx, x, v, resolver))),
            Expr::Vector(elems) | Expr::Set(elems) => {
                elems.iter().find_map(|x| walk(ctx, x, v, resolver))
            }
            Expr::Sym(_) | Expr::Var(_) => None,
        }
    }
    walk(ctx, e, v, &|id| crate::resolver(ctx, fn_names)(id)).unwrap_or_else(|| "Prop".into())
}

/// The three A1 rows the nullity bridge needs, found by SHAPE.
///
/// By shape and not by index: the field numbers are cumulative across the era's
/// whole axiom chain (`A1 → ax_0.., A2 → ax_12..`), so a hardcoded `ax_2` would
/// be right for one era and wrong for the next.
struct NullityParts {
    /// The statement's two sides, rendered.
    lhs: String,
    rhs: String,
    /// The rendered names of the Δ operator and of `\varnothing`.
    delta: String,
    null: String,
    /// `Δ (Δ a b) c = Δ a (Δ b c)` — field index.
    assoc: usize,
    /// `Δ a ∅ = a` — field index.
    vanish: usize,
    /// `Δ a a = ∅` — field index.
    self_delta: usize,
}

impl NullityParts {
    /// The bridge term: `l = r` from `h : Δ l r = ∅`.
    ///
    /// `l = Δ l ∅ = Δ l (Δ l r) = Δ (Δ l l) r = Δ ∅ r = Δ (Δ r r) r = Δ r (Δ r r)
    /// = Δ r ∅ = r`, each step one of A1's rows (associativity, the `∅` identity,
    /// the self-inverse) under `congrArg`. It is a DERIVATION, not an axiom: the
    /// corpus states `l = r` and proves `Δ l r = ∅`, and these rows are what makes
    /// the two the same proposition.
    ///
    /// Built as a fold rather than one literal, because the nesting is seven
    /// `Eq.trans` deep and a hand-counted parenthesis is a syntax error waiting to
    /// happen.
    fn term(&self, chain: &str) -> String {
        let (l, r, d, z) = (&self.lhs, &self.rhs, &self.delta, &self.null);
        let (a, v, s) = (self.assoc, self.vanish, self.self_delta);
        // Every spliced term is wrapped: `Delta a b` bare in an argument position
        // would parse as THREE arguments (`@Eq.trans _ Delta a b …`).
        let lp = format!("({l})");
        let rp = format!("({r})");
        let dlz = format!("({d} {lp} {z})");
        let dlr = format!("({d} {lp} {rp})");
        let dldlr = format!("({d} {lp} {dlr})");
        let dllr = format!("({d} ({d} {lp} {lp}) {rp})");
        let dzr = format!("({d} {z} {rp})");
        let drr = format!("({d} {rp} {rp})");
        let ddrrr = format!("({d} {drr} {rp})");
        let drdrr = format!("({d} {rp} {drr})");
        let drz = format!("({d} {rp} {z})");
        let steps: Vec<(String, String, String)> = vec![
            (lp.clone(), dlz.clone(), format!("Eq.symm (R.ax_{v} {lp})")),
            (
                dlz.clone(),
                dldlr.clone(),
                format!("@congrArg _ _ _ _ (fun x => {d} {lp} x) (Eq.symm ({chain}))"),
            ),
            (
                dldlr.clone(),
                dllr.clone(),
                format!("Eq.symm (R.ax_{a} {lp} {lp} {rp})"),
            ),
            (
                dllr.clone(),
                dzr.clone(),
                format!("@congrArg _ _ _ _ (fun x => {d} x {rp}) (R.ax_{s} {lp})"),
            ),
            (
                dzr.clone(),
                ddrrr.clone(),
                format!("@congrArg _ _ _ _ (fun x => {d} x {rp}) (Eq.symm (R.ax_{s} {rp}))"),
            ),
            (
                ddrrr.clone(),
                drdrr.clone(),
                format!("R.ax_{a} {rp} {rp} {rp}"),
            ),
            (
                drdrr.clone(),
                drz.clone(),
                format!("@congrArg _ _ _ _ (fun x => {d} {rp} x) (R.ax_{s} {rp})"),
            ),
            (drz.clone(), rp.clone(), format!("R.ax_{v} {rp}")),
        ];
        let last = steps.len() - 1;
        // Every `Eq.trans` in the fold runs from its own step to the SAME end term:
        // it composes `a → b` with the chain already built, whose type is `b → end`.
        let end = steps[last].1.clone();
        let mut acc = format!("({})", steps[last].2);
        for i in (0..last).rev() {
            acc = format!(
                "(@Eq.trans _ {} {} {} ({}) {acc})",
                steps[i].0, steps[i].1, end, steps[i].2
            );
        }
        acc
    }
}

/// Everything the bridge needs, or `None` when it does not apply.
///
/// It applies only to a stated `l = r` whose sides the nullity mapping leaves
/// alone (a nested `=` inside a side would move the goalposts) and whose class
/// chain actually carries A1's three rows.
fn nullity_parts(
    ctx: &Ctx,
    statement: &Expr,
    fields: &[Expr],
    fn_names: &std::collections::HashMap<u32, String>,
    sorts: &std::collections::HashSet<u32>,
) -> Option<NullityParts> {
    // The corpus's own nullity operator and empty element: whatever glyphs its
    // declarations marked, which is the only thing the engine may go on.
    let delta = ctx.declared_with_facet(Facet::Nullity)?.id as u32;
    let null = ctx.declared_with_facet(Facet::Null)?.id as u32;
    // Look THROUGH the statement's own quantifiers: `T.BT.01` states
    // `∀ a b, a Δ b = b Δ a`, and the equation the bridge connects is inside.
    let mut body = statement;
    while let Expr::Binder(_, _, inner) = body {
        body = inner;
    }
    let Expr::Apply(h, args) = body else {
        return None;
    };
    if h.primary != EQ_SYM || args.len() != 2 {
        return None;
    }
    let (l, r) = (&args[0], &args[1]);
    // The bridge connects the two sides THEMSELVES, so the nullity mapping must
    // leave them where they are — a nested `=` inside a side would move the goal.
    if map_nullity(l, delta, null) != *l || map_nullity(r, delta, null) != *r {
        return None;
    }
    let is_delta = |e: &Expr| matches!(e, Expr::Apply(d, a) if d.primary == delta && a.len() == 2);
    let is_null = |e: &Expr| matches!(e, Expr::Sym(a) if a.primary == null);
    let var_of = |e: &Expr| match e {
        Expr::Var(v) => Some(v.clone()),
        _ => None,
    };
    let mut assoc = None;
    let mut vanish = None;
    let mut self_delta = None;
    for (i, f) in fields.iter().enumerate() {
        // A class field is quantified (`∀ a, Eq (Delta a varnothing) a`); the
        // equation is what says which row it is.
        let mut f = f;
        while let Expr::Binder(_, _, inner) = f {
            f = inner;
        }
        let Expr::Apply(eq, fa) = f else { continue };
        if eq.primary != EQ_SYM || fa.len() != 2 {
            continue;
        }
        let (a, b) = (&fa[0], &fa[1]);
        // `Δ (Δ x y) z = Δ x (Δ y z)` — read structurally, with x, y, z pinned:
        // LHS `Δ (Δ x y) z` is `Apply(Δ, [Apply(Δ, [x, y]), z])` and RHS `Δ x (Δ y z)`
        // is `Apply(Δ, [x, Apply(Δ, [y, z])])`.
        if let (Expr::Apply(d1, lin), Expr::Apply(d2, rin)) = (a, b)
            && d1.primary == delta
            && d2.primary == delta
            && let Expr::Apply(d3, li) = &lin[0]
            && d3.primary == delta
            && let Expr::Apply(d4, ri) = &rin[1]
            && d4.primary == delta
        {
            let x = var_of(&rin[0]);
            let y = var_of(&li[1]);
            let z = var_of(&lin[1]);
            if x.is_some()
                && z.is_some()
                && var_of(&li[0]) == x
                && var_of(&ri[0]) == y
                && var_of(&ri[1]) == z
                && x != y
            {
                assoc.get_or_insert(i);
                continue;
            }
        }
        // `Δ x ∅ = x`
        if is_delta(a)
            && let Expr::Apply(_, da) = a
            && is_null(&da[1])
            && var_of(&da[0]).is_some()
            && var_of(&da[0]) == var_of(b)
        {
            vanish.get_or_insert(i);
            continue;
        }
        // `Δ x x = ∅`
        if is_delta(a)
            && let Expr::Apply(_, da) = a
            && var_of(&da[0]).is_some()
            && var_of(&da[0]) == var_of(&da[1])
            && is_null(b)
        {
            self_delta.get_or_insert(i);
        }
    }
    // The sides are rendered exactly as the type is: the same resolver, so a sort
    // glyph collapsed to the carrier in the statement is collapsed here too.
    let resolver = crate::resolver_with_sorts(ctx, fn_names, sorts);
    Some(NullityParts {
        lhs: qubitick_lean::render(l, &resolver),
        rhs: qubitick_lean::render(r, &resolver),
        delta: resolver(delta),
        null: resolver(null),
        assoc: assoc?,
        vanish: vanish?,
        self_delta: self_delta?,
    })
}

/// Emit a theorem's statement + proof as Lean text via the rewrite engine.
///
/// `class` is the section-class variable (from the module's class chain).
#[allow(clippy::too_many_arguments)]
pub fn emit_theorem(
    ctx: &Ctx,
    theorem: &Theorem,
    namespace: &str,
    class: &str,
    rules: &qubitick_rewrite::RuleTable,
    fn_names: &std::collections::HashMap<u32, String>,
    sorts: &std::collections::HashSet<u32>,
    relational_iffs: &std::collections::HashMap<u32, (Vec<String>, Expr)>,
    class_fields: &[Expr],
    // Whether `class` is actually declared in the environment this module sees
    // (`false` when the module has no axiom chain of its own and imports none).
    class_declared: bool,
    // Each constructor's declared fields and its carrier: the induction compiler asks
    // this how many hypotheses a recursor branch takes.
    // How many arguments each ground field takes: the carrier of a pinned term needs
    // the same arity as the field it pins.
    arity: &std::collections::HashMap<u32, usize>,
    // Whether the corpus's own ground gives a field an IMPLICIT carrier
    // (`{α : Sort 1} → …`), keyed by the field's bare name. A corpus that states
    // the signature itself (`Type: R.plus : \mathfrak{R} → \mathfrak{R}`) leaves
    // the field with no carrier to supply, and pinning one is an extra argument.
    implicit_carrier: &std::collections::HashMap<String, bool>,
    ctors: &qubitick_rewrite::CtorFields,
) -> Result<(String, Expr)> {
    // Only apply nullity form if the proof chain explicitly ends at \varnothing
    let is_nullity = match &theorem.proof.last() {
        Some(qubitick_model::ProofStep::Chain { rows }) => rows.last().is_some_and(|r| {
            if let Expr::Sym(ac) = &r.rhs {
                ctx.by_id(ac.primary as i64)
                    .is_some_and(|row| ctx.has_facet(&row.tex, Facet::Null))
            } else {
                false
            }
        }),
        _ => false,
    };
    // The nullity-form (x = ∅ ↦ Δ x ∅ = ∅) applies when the PROOF runs through
    // the Δ-encoding: its first row's lhs is itself a Δ-application (T_BT_01/04's
    // `(a∩b) Δ (b∩a) = …`). A pure ∩-chain ending at ∅ (T_BT_07's ledger
    // disjointness) keeps the plain goal — Δ-anchoring it would mismatch the
    // chain's raw-∩ lhs rows.
    let is_nullity = is_nullity
        && match &theorem.proof.first() {
            Some(qubitick_model::ProofStep::Chain { rows }) => rows
                .first()
                .and_then(|r| r.lhs.as_ref())
                .is_some_and(|lhs| {
                    ctx.declared_with_facet(Facet::Nullity).is_some_and(|r| {
                        matches!(lhs, Expr::Apply(h, _) if h.primary == r.id as u32)
                    })
                }),
            _ => false,
        };

    // The nullity encoding is a device of the PROOF, not of the stated statement.
    // The theorem states `l = r`; its proof establishes `Δ l r = ∅`, which the
    // corpus's nullity-anchored logic reads as the same proposition. Declaring the
    // theorem IN the nullity form made that visible to Lean but unusable to anything
    // citing it: a citing proof writes plain rows (`Δ ∅ a → Δ a ∅`) and the
    // nullity-form def cannot be applied to them. So the def keeps the statement the
    // corpus states, and the proof carries the encoding — the chain (compiled
    // against the nullity proposition) followed by the bridge A1's own rows provide.
    let (statement, bridge) =
        match nullity_parts(ctx, &theorem.statement, class_fields, fn_names, sorts) {
        Some(parts) if is_nullity => {
            let chain_stmt =
                unfold_relational(&nullity_form(ctx, &theorem.statement), ctx, relational_iffs);
            let chain =
                qubitick_rewrite::compile_steps(
                    ctx,
                    &chain_stmt,
                    &theorem.proof,
                    rules,
                    fn_names,
                    ctors,
                )?;
            (
                unfold_relational(&theorem.statement, ctx, relational_iffs),
                Some(parts.term(&chain)),
            )
        }
        _ => {
            let statement = if is_nullity {
                nullity_form(ctx, &theorem.statement)
            } else {
                theorem.statement.clone()
            };
            (unfold_relational(&statement, ctx, relational_iffs), None)
        }
    };
    /* A STATEMENT THE PARSER KEPT AS TEXT IS NOT A PROPOSITION.
     *
     * When the corpus's statement cannot be read, the parser keeps the whole line as
     * `Expr::Var(<source line>)` and the width check at `coverage.rs` reports it. The
     * emitter must refuse it too: a `Var` at statement position renders as a binder
     * `axiom Name : ∀ (mangled_line : Prop), …`, which is not a false statement about
     * the corpus — it is `True` with extra steps, and it silently passes every gate.
     * MEASURED before this guard: `T.BT.1.1`, `T.BT.2.2` and `T.BT.3.4` emitted
     * exactly that shape, and all three compiled clean.
     *
     * So the statement is re-read strictly here. If it still will not parse, the
     * reason is returned as the theorem's failure, which is what the build reports. */
    if let Expr::Var(raw) = &theorem.statement
        && (raw.contains(char::is_whitespace) || raw.contains('\\'))
    {
        // `coverage.rs` names the glyph; the shape alone is already fatal here.
        let head: String = raw.trim().chars().take(60).collect();
        anyhow::bail!(
            "statement was kept as unparsed source text (starts `{head}`): a theorem \
             whose statement is one opaque Var emits `axiom N : ∀ (_text : Prop), …`, \
             which asserts nothing about the corpus and passes every gate"
        );
    }
    // Sort glyphs render as the carrier `Prop`, matching the operator declarations.
    let resolver = crate::resolver_with_sorts(ctx, fn_names, sorts);
    /* EVERY FIELD OF THE GROUND IS POLYMORPHIC OVER ITS CARRIER, AND THE CARRIER IS
     * ALWAYS `Prop` HERE.
     *
     * A ground field is declared `{α : Sort 1} → α → α` (or, for the three
     * two-carrier fields `cong`, `cong_fn` and `comm`, `{α₁} → {α₂} → α₁ → α₂ → Prop`).
     * The carrier binds IMPLICITLY, so a use that supplies only the value arguments
     * leaves `α` unsolved and Lean refuses the whole statement:
     *
     *   don't know how to synthesize implicit argument `α`
     *
     * One such glyph costs the entire file — that single message accounted for
     * eleven of the eighteen lean errors this package started with.
     *
     * The ground's own axiom bodies already answer this the only way it can be
     * answered: they name the carrier POSITIONALLY behind an at-sign, one `Prop` per
     * carrier binder — `@cap_fn Prop a b`, `@Delta_fn Prop a b`. A theorem statement
     * is the same kind of term and needs the same spelling, so it is written the same
     * way: `@R.cong Prop Prop (..) (..)` for a two-carrier field, `@R.tick Prop t`
     * for a one-carrier field.
     *
     * MEASURED, against the real generated ground under Lean 4.35 with
     * `autoImplicit false`:
     *
     *   OK      @R.cong Prop Prop (@R.tau_0 Prop) (@R.mathbb_N Prop)
     *   OK      @R.div Prop (R.mathbb_R) (R.mathbb_R)
     *   OK      @R.tick Prop (R.tau_0)
     *   REJECTED  R.cong Prop (R.mathbb_N)          -- Prop read as a VALUE argument
     *   REJECTED  @R.cong Prop (R.mathbb_N)         -- only one of two carriers given
     *
     * A CARRIER IS AN APPLICATION, NOT AN ASCRIPTION. `@R.tau_0 Prop` supplies the
     * carrier to the implicit binder and yields the term; `(R.tau_0 : Prop)` instead
     * claims the field IS the type `Prop`, which is false and which Lean rejects the
     * moment anything is applied to it. */
    /* A BARE FIELD IS STILL A COMPLETE TERM AND STILL NEEDS ITS CARRIER.
     *
     * The rewrite below fixes a field that is APPLIED (it inserts the carrier in front
     * of the value arguments). A field used with nothing beside it — `\tau_0` standing
     * alone as one component of a tuple, say — has no argument to put a carrier in
     * front of, so it is fixed here instead, and the two together cover every use:
     *
     *   applied   R.tick (t)      ->  @R.tick Prop (t)
     *   bare      R.tau_0         ->  @R.tau_0 Prop
     *
     * Both are the ground's own spelling (`@cap_fn Prop a b`), and both were measured
     * to check under Lean 4.35 with `autoImplicit false`.
     *
     * A declared SORT is left alone: the sort resolver answers it as the carrier
     * itself, and in a binder TYPE it has to stay a type. */
    let field_name = crate::resolver(ctx, fn_names);
    /* A SORT GLYPH IN A TERM POSITION IS ITS OWN CARRIER'S TERM.
     *
     * `\tau` is a generated sort, and `resolver_with_sorts` answers it with the
     * carrier `Prop` — right for a BINDER TYPE (`∀ (t : Prop)`), wrong for a TERM,
     * where the statement needs a value of that carrier. The ground declares the
     * field `tau : {α : Sort 1} → α`, so the value is `@R.tau Prop`. Leaving the
     * resolver's `Prop` there put a TYPE where a term belongs and Lean rejected the
     * application:
     *
     *   The argument @BT_V.mathbb_N has type {α : Type} → α of sort Type 1
     *   but is expected to have type Prop ... in the application BT_V.cong
     *
     * The renderer consults the pin for a BARE glyph only, so a binder type is
     * untouched and keeps the resolver's `Prop`. */
    // THE THREE FIELDS THAT DECLARE TWO CARRIERS, from the ground itself:
    //   cong    : {α₁ : Sort 1} → {α₂ : Sort 1} → α₁ → α₂ → Prop
    //   cong_fn : {α₁ : Sort 1} → {α₂ : Sort 1} → α₁ → α₂ → Prop
    //   comm    : {a : Sort 1} → {b : Sort 1} → a → b → Prop
    // Every other field declares one, and the seven that declare none name no `R.`
    // field at all.
    const TWO_CARRIER: [&str; 3] = ["cong", "cong_fn", "comm"];
    let pin = |id: u32| -> Option<String> {
        let name = field_name(id);
        if !name.starts_with("R.") {
            return None;
        }
        let bare = name.strip_prefix("R.").unwrap_or(&name);
        // `mathtt_set` is the one field whose carrier is decided by its ARGUMENT,
        // not by the use site: it takes an element type and returns Prop. Pinning
        // it to `Prop` would demand a Prop where a tuple type belongs, so it is
        // left to Lean to solve from the argument it is given.
        /* `mathtt_set` AND `mathcal_F` ARE NOT PINNED, and that is a measurement.
         *
         * Both take an ELEMENT TYPE as their carrier and a value of it as their
         * argument, so their carrier is decided by the argument, not by the use
         * site. The corpus passes a tuple — `\mathtt{set}((0,1,2,3))`,
         * `\mathcal{F}((G_1, s_1))` — whose type is `Prod Prop Prop`, and pinning
         * the head to `Prop` demands a `Prop` where that product belongs:
         *
         *   Application type mismatch: The argument Prop has type Type of sort
         *   Type 1 but is expected to have type Type 1 of sort Type 2
         *
         * Left alone, Lean solves the carrier from the tuple and the statement
         * checks. Nothing is left unsolved, because the argument is always there. */
        /* `mathtt_set`, `mathcal_F`, `circ` AND THE OTHER STRUCTURE-BUILDING GLYPHS
         * ARE NOT PINNED, and that is a measurement, not an omission.
         *
         * Each takes AN ELEMENT TYPE as its carrier and values of it as
         * arguments, so its carrier is decided by the argument, not the use site.
         * The corpus passes a tuple — `\mathtt{set}((0,1,2,3))`,
         * `\mathcal{F}((G_1, s_1))`, `(G_2, s_2) \circ (G_1, s_1)` — whose type
         * is `Prod Prop Prop`. Pinning the head to `Prop` demands a `Prop` where
         * that product belongs:
         *
         *   Application type mismatch: Prod.mk BT.G_2 s_2 has type Prod Prop Prop
         *   but is expected to have type Prop
         *
         * Left alone, Lean solves the carrier from the tuple and the statement
         * checks. Nothing is left unsolved, because the argument is always there. */
        if matches!(
            bare,
            "mathtt_set" | "mathtt_set_fn" | "mathcal_F" | "mathcal_F_fn" | "circ" | "circ_fn"
        ) {
            return None;
        }
        /* THE CARRIER A FIELD IS PINNED TO DEPENDS ON ITS OWN ARITY.
         *
         * A field declared `{α : Sort 1} → α → … → α` is a FUNCTION at carrier
         * `α`, and a bare occurrence of it is a value of that function type. So
         * an arity-0 field pins to `Prop` (its value is a proposition), while an
         * arity-1 field pins to `Prop → Prop`:
         *
         *   (@R.g_1_ Prop)      : Prop            -- arity 0
         *   (@R.tick Prop)      : Prop → Prop     -- arity 1
         *
         * MEASURED, on the real ground: `@R.cong (Prop → Prop) Prop (@R.tick Prop)
         * (@R.g_1_ Prop)` checks, and the uniform `Prop` carrier it replaces was
         * exactly the "has type Prop → Prop but is expected to have type Prop"
         * failure in T.BT.0.2 and T.BT.2.1. */
        /* `cong` IS NOT PINNED, and this is a measurement, not a preference.
         *
         * Its two carriers are the types of its two VALUE arguments, so they are
         * only known once those arguments are. Pinning the head to `Prop Prop`
         * fixed `a1 := Prop` and then rejected the very argument the corpus
         * supplies for it:
         *
         *   (@R.cong Prop Prop) (@R.tick Prop) (@R.g_1_ Prop)
         *   The argument ISA.tick has type Prop → Prop but is expected to have
         *   type Prop in the application BT_V.cong ISA.tick
         *
         * Left alone, Lean solves both carriers from the arguments, which is
         * exactly right and is what the two-carrier arity is FOR. `comm` is the
         * same shape and gets the same treatment.
         *
         * The value arguments themselves are still pinned — `(@R.tick Prop)` — so
         * nothing is left unsolved; only the head defers. */
        if TWO_CARRIER.contains(&bare) {
            return None;
        }
        /* WHETHER THE FIELD HAS A CARRIER AT ALL IS A FACT ABOUT ITS DECLARATION.
         *
         * Two ground shapes meet here. A corpus whose `Type:` names the field
         * WITHOUT a signature (`Type: R.Delta`) leaves the project's ground to
         * invent one, and bt_corpus's does: `{α : Sort 1} → α → α → α`, an
         * IMPLICIT carrier that must be supplied positionally at every use. A
         * corpus that states the signature itself (`Type: R.plus : \mathfrak{R}
         * → \mathfrak{R} → \mathfrak{R}`) has none: the scaffolded class writes
         * `plus : E → E → E` and `(@R.plus Prop)` is then an extra argument Lean
         * rejects ("Application type mismatch: The argument").
         *
         * So ask the corpus: a glyph that declares its own arrow signature is not
         * a scheme and gets nothing; a glyph the ground types gets the carriers.
         * The value arguments still tell an ELEMENT (`unit : E`) from a function,
         * which is why arity is read as well. */
        let bare_name = name.trim_start_matches("R.");
        if arity.get(&id).copied().unwrap_or(0) == 0 {
            return None;
        }
        if !implicit_carrier.get(bare_name).copied().unwrap_or(false) {
            return None;
        }
        let n = 1;
        /* THE CARRIER APPLICATION IS PARENTHESISED, and it has to be.
         *
         * `@`-application is greedy in exactly the wrong way here: written
         * `@R.cong Prop Prop @R.tau Prop`, Lean takes `@R.tau` as cong's first
         * VALUE argument, which makes the instance projector's own argument
         * explicit and leaves the carrier `Prop` to land on the next value —
         *
         *   The argument @ISA.tau R.toISA has type {α : Type} → α of sort Type 1
         *   but is expected to have type Prop ... in the application BT_V.cong
         *
         * The parentheses close the carrier application before the enclosing
         * application reads its arguments, so each pinned glyph is one complete
         * term: `(@R.cong Prop Prop) (@R.tau Prop) (@R.mathbb_N Prop)`. A pinned
         * HEAD keeps working, because `(@R.tick Prop) t` is the same term as
         * `@R.tick Prop t`. */
        let mut text = format!("(@{name}");
        for _ in 0..n {
            text.push_str(" Prop");
        }
        text.push(')');
        Some(text)
    };
    let mut stmt = qubitick_lean::render_pinned(&statement, &resolver, &pin);
    /* THE CARRIER ARGUMENT NEEDS ITS AT-SIGN.
     *
     * The resolver renders a sort glyph as the carrier `Prop`, so a field applied to one
     * is written `R.cong Prop (R.mathbb_N)` — but `cong` takes its carrier as an IMPLICIT
     * `{alpha : Sort 1}`, and `Prop` as an explicit argument is a term of type `Type`, so
     * Lean rejects the whole statement:
     *
     *   Application type mismatch: The argument Prop has type Type of sort Type 1
     *   but is expected to have type ?m of sort Type in the application BT_V.cong Prop
     *
     * A leading at-sign supplies the carrier to the implicit binder and the statement
     * checks (measured: `@R.cong Prop Prop R.tau_0 R.g_0` is accepted; the same text
     * without the at-sign is rejected). The ground's own axiom bodies already do exactly
     * this — see `render_axiom_field` — so this is the same reading of the same name,
     * applied to a theorem statement.
     *
     * Longest name first, so a shorter name that is a prefix of a longer one cannot
     * shadow it. */
    // Everything the statement needs is now written by the renderer: a bare glyph
    // carries its carrier, and an applied head carries the carriers its field
    // declares. Nothing is patched as text afterwards.

    // The proof: the bridge when the nullity encoding was used, the chain otherwise.
    //
    // AN ADMITTED THEOREM HAS NO PROOF TO COMPILE, and it is not a mistake to emit one: the
    // corpus says "stated, not yet proved" by carrying no steps (`Proof:` absent, empty, or
    // `\sorry` — all three parse to an empty vector). It is emitted as an AXIOM below, which
    // is why nothing is compiled here. The alternative this replaced — an empty chain
    // compiled to `Eq.refl`, written out as `fun a => Eq.refl _` — proved every statement
    // that happened to be a definitional identity and reported it `verified`.
    let admitted = theorem.proof.is_empty();
    let proof = if admitted {
        String::new()
    } else {
        match &bridge {
            Some(bridge) => bridge.clone(),
            None => qubitick_rewrite::compile_steps(
                ctx,
                &statement,
                &theorem.proof,
                rules,
                fn_names,
                ctors,
            )?,
        }
    };

    let quantifiers = outer_binder_vars(ctx, &statement);
    // A statement that leaves its parameters FREE binds them here. Without this the
    // emitted `def N : <stmt> := <proof>` let Lean's `autoImplicit` capture `a b c d`
    // as IMPLICIT variables, so the definition was a nullary proposition — and a
    // proof that APPLIES it (`IntAddInterchange (…)`) failed with `Unknown constant
    // CoeFun`, which then made every later citation of that theorem an `Unknown
    // identifier`. A citing module never saw this: it declares the cited theorem as
    // an assumed lemma WITH explicit `∀` binders. A scope module, which applies the
    // real `def`, needs the theorem to bind its own parameters.
    let free: Vec<(String, String)> = free_idents(&statement)
        .into_iter()
        .filter(|v| !quantifiers.contains(v))
        .map(|v| {
            let sort = free_var_sort(ctx, &statement, &v, fn_names);
            (v, sort)
        })
        .collect();
    let stmt = if free.is_empty() {
        stmt
    } else {
        let binders = free
            .iter()
            .map(|(v, t)| {
                // A statement kept as raw text (`Expr::Var` of a whole line) is
                // exactly the free-"identifier" that is not one: binding it
                // verbatim wrote `∀ ((\exists! ... : Prop), ...)` and Lean
                // refused the token. The same cleaning the renderer applies to
                // every variable name keeps the wrapper a valid identifier.
                format!("∀ ({} : {t}), ", qubitick_lean::render::lean_var(v))
            })
            .collect::<String>();
        format!("{binders}{stmt}")
    };
    let mut params: Vec<String> = free.iter().map(|(v, _)| v.clone()).collect();
    params.extend(quantifiers.iter().cloned());
    let intro = if params.is_empty() {
        String::new()
    } else {
        format!("fun {} => ", params.join(" "))
    };

    let body = if admitted {
        /* AN ADMITTED THEOREM IS AN AXIOM OF ITS OWN MODULE, not a hidden `sorry`.
           Two reasons, and they are the answer to "how do we express sorry in a ground with
           no axioms": declaring Lean's `sorryAx` in `Core.lean`/`HL.lean` would put a
           prove-ANYTHING axiom in the shipped ground (a ground that is deliberately
           axiom-free: no propext, no funext, no Classical.choice, no Quot.sound), whereas
           `axiom <Name> : <statement>` assumes exactly the one statement the author has not
           proved — local, named, and countable by `#print axioms`, and the build reports it
           (`proof.admitted`, and the report's `admitted` count). */
        format!("axiom {} : {stmt}\n", crate::module::lemma_name(&theorem.base.name))
    } else if proof.contains('\n') {
        let mut b = format!("def {} : {stmt} :=\n", crate::module::lemma_name(&theorem.base.name));
        for (i, line) in proof.lines().enumerate() {
            b.push_str("  ");
            if i == 0 {
                b.push_str(&intro);
            }
            b.push_str(line);
            b.push('\n');
        }
        b
    } else {
        format!(
            "def {} : {stmt} :=\n  {intro}{proof}\n",
            crate::module::lemma_name(&theorem.base.name)
        )
    };
    let _ = namespace;
    // The statement is returned WITH the text: a citation of this theorem has to be
    // stated the way the theorem was emitted (the nullity form, the unfolded
    // relation), or the proof that applies it builds a term of the wrong type —
    // `DeltaComm ∅ a : Eq (Delta (Delta ∅ a) (Delta a ∅)) ∅` where the rule said
    // `Eq (Delta ∅ a) (Delta a ∅)`.
    // A module with no axiom chain at all (an era whose own axioms live in an
    // earlier era, and which imports none) has no class to hypothesize: emitting the
    // section anyway named a class that was never declared, and `{R : ISA}` let
    // Lean's `autoImplicit` bind it to a fresh variable instead.
    if !class_declared {
        return Ok((body, statement));
    }
    // `[R : Realm]` and not `{R : Realm}`: the class hypothesis is an INSTANCE, so
    // Lean's instance synthesis finds it at every use site. An ordinary implicit is
    // only ever resolved by unification against the expected type, and a theorem
    // whose proof cites an axiom field carries `R` in its own type while its
    // STATEMENT does not — so a citation of it (`DeltaComm l varnothing` in another
    // proof) could not supply `R` and failed with `don't know how to synthesize
    // implicit argument R`.
    Ok((
        format!("section\nvariable [R : {class}]\n\n{}end\n", body),
        statement,
    ))
}

/// Replace applications of iff-defined relational glyphs (`R X Y` where
/// `R a b \leftrightarrow body`) by `body` with `a↦X, b↦Y`. Relational heads in
/// a theorem STATEMENT become the body the proof-chain actually reasons over.
pub fn unfold_relational(
    e: &Expr,
    ctx: &Ctx,
    iff_map: &std::collections::HashMap<u32, (Vec<String>, Expr)>,
) -> Expr {
    use qubitick_model::Binder;
    let is_sort_atom = |a: &Expr| -> bool {
        use qubitick_model::Expr as E;
        let head = match a {
            E::Sym(ac) => ac.primary,
            E::Apply(ac, _) => ac.primary,
            _ => return false,
        };
        ctx.is_declared_sort(head as i64)
    };
    match e {
        Expr::Apply(h, args) => {
            if let Some((params, body)) = iff_map.get(&h.primary) {
                // A SORT-typed operand (`\mathbb{Z} ⊆ \mathbb{Q}`) must NOT unfold
                // to the Prop-\cap form — that builds `\mathbb{Z} ∩ \mathbb{Q}`
                // over a Type. Keep set-level inclusions opaque.
                if params.len() == args.len() && !args.iter().any(is_sort_atom) {
                    let subs: Vec<(String, Expr)> =
                        params.iter().cloned().zip(args.iter().cloned()).collect();
                    let unfolded = qubitick_pattern::expr_subst(body, &subs);
                    // Avoid infinite idempotence: don't re-unfold the SAME head that
                    // just produced this body (the body may re-reference the glyph).
                    if unfolded != *e {
                        return unfolded;
                    }
                }
            }
            Expr::Apply(
                h.clone(),
                args.iter().map(|a| unfold_relational(a, ctx, iff_map)).collect(),
            )
        }
        Expr::Binder(k, binders, body) => Expr::Binder(
            *k,
            binders
                .iter()
                .map(|b| Binder {
                    vars: b.vars.clone(),
                    ty: unfold_relational(&b.ty, ctx, iff_map),
                })
                .collect(),
            Box::new(unfold_relational(body, ctx, iff_map)),
        ),
        Expr::Bracket(bb, els) => Expr::Bracket(
            *bb,
            els.iter().map(|x| unfold_relational(x, ctx, iff_map)).collect(),
        ),
        other => other.clone(),
    }
}

/// The variables bound by a statement's OUTER `∀`/`∃` binders, in order.
///
/// Only the leading quantifiers are collected: those are the ones a proof term
/// must abstract over to see the corpus's metavariables (`\forall a b : E, …`).
/// A binder nested inside the proposition (e.g. the `\exists t` in A1.9) is part
/// of the goal and is introduced by the relevant proof step instead.
fn outer_binder_vars(ctx: &Ctx, e: &Expr) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = e;
    // Leading `∀` binders first (they are the corpus metavariables a proof term
    // abstracts over).
    while let Expr::Binder(_, binders, body) = cur {
        for b in binders {
            out.extend(b.vars.iter().cloned());
        }
        cur = body;
    }
    // Then each leading implication premise is introduced as a hypothesis proof in
    // the SAME names the proof compiler notes (`h`, `h1`, … — see
    // rewrite/compile.rs), so a proof citing `[h]` resolves. `a = b \to c` is
    // bound `fun a b h => …` with `h : Eq a b`.
    let is_arrow = |id: u32, _resolved: &str| -> bool {
        // An implication is the declaration FORMAT's arrow token, found by the glyph
        // the corpus writes — not by the Lean name it happened to resolve to.
        id == 0
            || ctx
                .by_id(id as i64)
                .is_some_and(|r| qubitick_model::format::is_implication(&r.tex))
    };
    let mut k = 0usize;
    while let Expr::Apply(h, args) = cur {
        let resolved = ctx
            .by_id(h.primary as i64)
            .map(|r| r.lean_name.clone())
            .unwrap_or_default();
        if args.len() == 2 && is_arrow(h.primary, &resolved) {
            out.push(if k == 0 { "h".to_string() } else { format!("h{k}") });
            k += 1;
            cur = &args[1];
        } else {
            break;
        }
    }
    out
}

/// Emit a corpus `=` in its nullity-anchored form.
///
/// The corpus's equality is nullity-anchored — `x = y` ⟺ `x Δ y = ∅`, as
/// `prelude/Qubitick/Core.lean` states ("Canonically equality is nullity-anchored
/// ... a Δ a = ∅, a Δ ∅ = a are A1 rows"). So a theorem's stated equality is
/// emitted as `Eq (Delta l r) varnothing`, which is exactly what the corpus
/// proof chains establish (they run to `∅`).
fn nullity_form(ctx: &Ctx, e: &Expr) -> Expr {
    // Nullity-anchored equality is `x Δ y = ∅`: the corpus's nullity op and its
    // empty element, each found by the declaration that marked it.
    let delta = ctx.declared_with_facet(Facet::Nullity).map(|r| r.id as u32);
    let null = ctx.declared_with_facet(Facet::Null).map(|r| r.id as u32);
    match (delta, null) {
        (Some(delta), Some(null)) => map_nullity(e, delta, null),
        _ => e.clone(),
    }
}

fn map_nullity(e: &Expr, delta: u32, null: u32) -> Expr {
    match e {
        Expr::Apply(h, args) if h.primary == EQ_SYM && args.len() == 2 => {
            let l = map_nullity(&args[0], delta, null);
            let r = map_nullity(&args[1], delta, null);
            let diff = Expr::Apply(AtomicComposite::new(delta), vec![l, r]);
            Expr::Apply(
                AtomicComposite::new(EQ_SYM),
                vec![diff, Expr::Sym(AtomicComposite::new(null))],
            )
        }
        Expr::Binder(k, binders, body) => Expr::Binder(
            *k,
            binders.clone(),
            Box::new(map_nullity(body, delta, null)),
        ),
        _ => e.clone(),
    }
}

/// Mark a test fixture row as DECLARED with a facet — what a corpus node's
/// `Role:` does. A use-only row classifies nothing, so a fixture that wants the
/// rewriter to find the corpus's nullity operator must declare it.
#[cfg(test)]
fn declaring(
    mut row: qubitick_db::queries::SymbolRow,
    facet: qubitick_model::corpus::Facet,
) -> qubitick_db::queries::SymbolRow {
    row.facets |= facet.bits();
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use qubitick_model::{AtomicComposite, Expr, NodeBase};

    /// A one-row reflexive chain — a proof that exists, for the tests that are about the `def`
    /// form. A theorem with NO rows is an admitted one and is emitted as an axiom (see
    /// `an_admitted_theorem_is_an_axiom_and_not_a_placeholder`), so a test that wants a proof
    /// term has to write one.
    fn reflexive(e: Expr) -> Vec<qubitick_model::ProofStep> {
        vec![qubitick_model::ProofStep::Chain {
            rows: vec![qubitick_model::ChainRow {
                line: 1,
                lhs: None,
                rhs: e,
                rel: qubitick_model::StepRel::Eq,
                just: qubitick_model::ChainJust::Rfl,
            }],
        }]
    }

    fn base() -> NodeBase {
        NodeBase {
            id: 1,
            kind: qubitick_model::NodeKind::Theorem,
            era: qubitick_model::Era::Era0,
            strata: qubitick_model::Strata(0),
            name: "Thm1".into(),
            req: vec![],
            derived: vec![],
            note: None,
        }
    }

    #[test]
    fn emits_theorem() {
        let ctx = Ctx::from_rows("Era0/Strata0", vec![]);
        let thm = Theorem {
            base: base(),
            statement: Expr::Sym(AtomicComposite::new(1)),
            proof: reflexive(Expr::Sym(AtomicComposite::new(1))),
            tag: qubitick_model::PhysOrMath::Math,
        };
        let (out, _) = emit_theorem(
            &ctx,
            &thm,
            "Qubitick.HL",
            "ISA",
            &qubitick_rewrite::RuleTable::new(),
            &Default::default(),
            &Default::default(),
            &std::collections::HashMap::new(),
            // No class chain and no class in scope: the test theorems are pure
            // `Eq` statements with no axiom field to cite.
            &[],
            true,
            &Default::default(),
            &std::collections::HashMap::new(),
            &Default::default(),
        )
        .unwrap();
        assert!(out.contains("def Thm1"));
        // `[R : ISA]`, not `{R : ISA}`: the class hypothesis is an INSTANCE, so a
        // citation of a theorem whose proof cites an axiom field can synthesize it.
        assert!(out.contains("variable [R : ISA]"), "{out}");
    }

    /// A proof term must BIND the theorem's `∀`-bound variables.
    ///
    /// Regression: the compiled chain was emitted as a bare term, so Lean reported
    /// `Unknown identifier 'a'` on the first occurrence of any metavariable —
    /// the theorem's own binder never entered the proof's scope.
    #[test]
    fn proof_term_binds_the_outer_quantified_variables() {
        use qubitick_db::queries::SymbolRow;
        let row = |id: i64, tex: &str| SymbolRow { facets: 0,
            id,
            scope: "Era0/Strata0".into(),
            tex: tex.into(),
            display: tex.into(),
            lean_name: tex.trim_start_matches('\\').to_string(),
            trigger: None,
            kind: "notation".into(),
            role: None,
            precedence: None,
            home_node: 1,
            elab: None,
            binder_kind: None,
        };
        let ctx = Ctx::from_rows(
            "Era0/Strata0",
            vec![declaring(row(5, "\\Delta"), Facet::Nullity)],
        );
        let b = qubitick_model::Binder {
            vars: vec!["a".into(), "b".into()],
            ty: Expr::var("E"),
        };
        let body = Expr::Apply(
            AtomicComposite::new(5),
            vec![Expr::var("a"), Expr::var("b")],
        );
        let thm = Theorem {
            base: base(),
            statement: Expr::Binder(qubitick_model::BinderKind::Forall, vec![b], Box::new(body.clone())),
            proof: reflexive(body),
            tag: qubitick_model::PhysOrMath::Math,
        };
        let (out, _) = emit_theorem(
            &ctx,
            &thm,
            "Qubitick.HL",
            "ISA",
            &qubitick_rewrite::RuleTable::new(),
            &Default::default(),
            &Default::default(),
            &std::collections::HashMap::new(),
            // No class chain and no class in scope: the test theorems are pure
            // `Eq` statements with no axiom field to cite.
            &[],
            false,
            &Default::default(),
            &std::collections::HashMap::new(),
            &Default::default(),
        )
        .unwrap();
        // `E` is free in this statement (it appears only as the binder `a`/`b`'s
        // sort), so it is bound here too, ahead of the statement's own `∀ a b`. The
        // proof term must abstract it: an unbound name would be captured by Lean's
        // `autoImplicit` as an implicit variable, and the definition would become a
        // nullary proposition that no proof could apply.
        assert!(
            out.contains("fun E a b =>"),
            "proof term must abstract the quantified and free variables:\n{out}"
        );
        assert!(
            !out.contains("by rfl"),
            "a bare-prelude module cannot use tactic syntax:\n{out}"
        );
    }

    /// AN ADMITTED THEOREM IS AN AXIOM, NOT A PLACEHOLDER PROOF.
    ///
    /// The corpus says "stated, not yet proved" by carrying no steps — `Proof:` absent, empty,
    /// or `\sorry`. What the emitter used to write for that was `fun a => Eq.refl _`, which
    /// proved every statement that happened to be a definitional identity (so `a Δ ∅ = a`
    /// reported `verified` with no proof at all) and failed on everything else with a Lean
    /// `Type mismatch` that never mentioned the missing proof. Now the statement is assumed:
    /// one axiom, named, local to the module — so the ground stays axiom-free (`Core.lean`/
    /// `HL.lean` deliberately declare no `sorryAx`) and the build reports it as admitted.
    #[test]
    fn an_admitted_theorem_is_an_axiom_and_not_a_placeholder() {
        let ctx = Ctx::from_rows("Era0/Strata0", vec![]);
        let thm = Theorem {
            base: base(),
            statement: Expr::Sym(AtomicComposite::new(1)),
            proof: vec![],
            tag: qubitick_model::PhysOrMath::Math,
        };
        let (out, _) = emit_theorem(
            &ctx,
            &thm,
            "Qubitick.HL",
            "ISA",
            &qubitick_rewrite::RuleTable::new(),
            &Default::default(),
            &Default::default(),
            &std::collections::HashMap::new(),
            &[],
            true,
            &Default::default(),
            &std::collections::HashMap::new(),
            &Default::default(),
        )
        .unwrap();
        assert!(out.contains("axiom Thm1 :"), "an admitted theorem is assumed, not proved:\n{out}");
        assert!(!out.contains("Eq.refl"), "no placeholder proof may stand in for one:\n{out}");
        assert!(!out.contains("sorryAx"), "and no prove-anything axiom enters the ground:\n{out}");
    }

    #[test]
    fn emits_stated_equality_in_nullity_form() {
        // The corpus's '=' is nullity-anchored, so `a D b = b D a` is emitted as
        // `Eq (Delta (Delta a b) (Delta b a)) varnothing` — the proposition the
        // corpus proof chains actually establish.
        use qubitick_db::queries::SymbolRow;
        let row = |id: i64, tex: &str| SymbolRow { facets: 0,
            id,
            scope: "Era0/Strata0".into(),
            tex: tex.into(),
            display: tex.into(),
            lean_name: tex.trim_start_matches('\\').to_string(),
            trigger: None,
            kind: "notation".into(),
            role: None,
            precedence: None,
            home_node: 1,
            elab: None,
            binder_kind: None,
        };
        let ctx = Ctx::from_rows(
            "Era0/Strata0",
            vec![
                declaring(row(5, "\\Delta"), Facet::Nullity),
                declaring(row(6, "\\varnothing"), Facet::Null),
            ],
        );
        let eq = |l: Expr, r: Expr| {
            Expr::Apply(AtomicComposite::new(qubitick_model::EQ_SYM), vec![l, r])
        };
        let delta = |l: Expr, r: Expr| Expr::Apply(AtomicComposite::new(5), vec![l, r]);
        let a = Expr::var("a");
        let b = Expr::var("b");
        let statement = eq(delta(a.clone(), b.clone()), delta(b.clone(), a.clone()));
        let thm = Theorem {
            base: base(),
            statement,
            // `nullity_form` applies only when the chain actually finishes at `∅`
            // (that is what makes it a nullity proof), so give it such a chain:
            // first row's lhs is a Δ-application (the T_BT_01-style Δ-encoded
            // opening), last row's rhs is \varnothing — together they make both
            // `is_nullity` clauses true.
            proof: vec![qubitick_model::ProofStep::Chain {
                rows: vec![
                    qubitick_model::ChainRow {
                        line: 1,
                        lhs: Some(delta(a.clone(), b.clone())),
                        rhs: delta(a.clone(), b.clone()),
                        rel: qubitick_model::StepRel::Eq,
                        just: qubitick_model::ChainJust::Rfl,
                    },
                    qubitick_model::ChainRow {
                        line: 1,
                        lhs: Some(Expr::Sym(AtomicComposite::new(6))),
                        rhs: Expr::Sym(AtomicComposite::new(6)),
                        rel: qubitick_model::StepRel::Eq,
                        just: qubitick_model::ChainJust::Rfl,
                    },
                ],
            }],
            tag: qubitick_model::PhysOrMath::Math,
        };
        let (out, _) = emit_theorem(
            &ctx,
            &thm,
            "Qubitick.HL",
            "ISA",
            &qubitick_rewrite::RuleTable::new(),
            &Default::default(),
            &Default::default(),
            &std::collections::HashMap::new(),
            // No class chain and no class in scope: the test theorems are pure
            // `Eq` statements with no axiom field to cite.
            &[],
            false,
            &Default::default(),
            &std::collections::HashMap::new(),
            &Default::default(),
        )
        .unwrap();
        assert!(
            out.contains("Eq (Delta (Delta a b) (Delta b a)) varnothing"),
            "expected nullity form, got:\n{out}"
        );
    }
}
