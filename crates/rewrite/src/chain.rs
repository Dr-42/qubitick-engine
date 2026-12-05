//! `Chain` step compilation: an `@Eq.trans` composition (Document 5 §8.2.1).
//!
//! An equality `Chain` is not a tactic `calc` block; it is a CIC kernel term
//! built from nested `@Eq.trans` applications. Each row contributes a term proving
//! `Eq lhs rhs`, and rows are folded right-to-left.

use crate::env::Env;
use crate::rules::CiteKey;
use crate::termctx::TermCtx;
use anyhow::{Result, bail};
use qubitick_ctx::Ctx;
use qubitick_lean::render as lean_render;
use qubitick_model::{ChainJust, ChainRow, Expr};

/// Compile a `ProofStep::Chain` into a `@Eq.trans` term.
///
/// For rows `[a = b, b = c]` the result is
/// `@Eq.trans _ a b c <term a= b> (@Eq.trans _ b c c <term b=c> (Eq.refl c))`.
/// A trailing identity `Eq.refl <last_rhs>` closes the composition.
pub fn compile_chain(
    ctx: &Ctx,
    tc: &TermCtx,
    env: &Env,
    rows: &[ChainRow],
    rules: &crate::rules::RuleTable,
) -> Result<String> {
    if rows.is_empty() {
        /* NO ROWS IS NOT A PROOF. This returned the bare text `Eq.refl`, which the emitter
           wrote as `fun a => Eq.refl _` — so an unfinished proof of a DEFINITIONAL identity
           (`a Δ ∅ = a` unfolds to `a`) type-checked and the corpus reported `verified`, while
           anything else failed with a Lean `Type mismatch` that never mentioned the missing
           proof. An admitted theorem is emitted as an axiom (`crates/emit/src/theorem.rs`),
           and a chain that reaches here with no rows is a caller bug. */
        bail!("a proof chain with no rows is not a proof — an admitted theorem is an axiom");
    }

    let mut seen: Vec<(String, String, String)> = Vec::new();
    let mut prev_rhs_expr: Option<Expr> = None;
    for row in rows {
        let lhs_expr = match &row.lhs {
            Some(l) => l.clone(),
            None => prev_rhs_expr.clone().unwrap_or_else(|| row.rhs.clone()),
        };
        let lhs = lean_render(&lhs_expr, &|id| tc.resolve(id));
        let rhs = lean_render(&row.rhs, &|id| tc.resolve(id));
        // A failure here is a failure of ONE written row: say which, because the
        // row's own two sides plus its index are what locate the line in the file.
        let just = render_just(ctx, tc, env, &row.just, &lhs_expr, &row.rhs, rules)
            .map_err(|e| anyhow::anyhow!("row {}: {e}", row.line))?;
        seen.push((lhs.clone(), rhs.clone(), just));
        prev_rhs_expr = Some(row.rhs.clone());
    }

    Ok(fold_trans(&seen))
}

/// Fold the collected row terms into nested `@Eq.trans` applications.
fn fold_trans(rows: &[(String, String, String)]) -> String {
    /* A ONE-ROW CHAIN IS ITS ROW. Wrapping it in `@Eq.trans … (just) (Eq.refl rhs)` asks
       Lean to accept `just`, whose type is `lhs = lhs` for a definitional step, as a value
       of `lhs = rhs` — a defeq unification the elaborator performs from an EXPECTED type
       (which is how `Eq.refl lhs` closes a definitional goal) but not from an argument's
       type. Measured on a row over a case-defined operator:
       `Type mismatch … Eq.trans (Eq.refl (oplus tau_0 (caret a))) (Eq.refl (caret a))`. */
    if rows.len() == 1 {
        return rows[0].2.clone();
    }
    // The whole chain ends at the LAST row's rhs. Start from the end, closed by
    // `Eq.refl <last-rhs>`, and fold forward: `@Eq.trans _ lhs_i rhs_i final
    // (just_i) (rest)` — the final endpoint is the LAST row's rhs throughout, not
    // the current row's rhs (the old code used `(rhs) (rhs)`, which only held for a
    // single-row chain and produced mis-typed terms for multi-step proofs).
    let final_ep = rows
        .last()
        .map(|r| r.1.clone())
        .unwrap_or_default();
    let mut term = format!("Eq.refl ({final_ep})");
    for (lhs, rhs, just) in rows.iter().rev() {
        term = format!("@Eq.trans _ ({lhs}) ({rhs}) ({final_ep}) ({just}) ({term})");
    }
    term
}

/// Compile the per-row justification into a term proving `Eq lhs rhs`.
///
/// Closed forms:
///   * `[\equiv]`             — kernel conversion (definitional / recursor step)
///   * `[h]` / `[hN]` / `[^i]` — a local hypothesis in scope (via `env`)
///   * `[A1.N]` / `[D.BT.N]`  — an axiom line or definitional rule
///   * `[rev X]`              — parser-side; must not appear here (see the bail below)
fn render_just(
    ctx: &Ctx,
    tc: &TermCtx,
    env: &Env,
    just: &ChainJust,
    lhs: &Expr,
    rhs: &Expr,
    rules: &crate::rules::RuleTable,
) -> Result<String> {
    let _ = ctx;
    let l = lean_render(lhs, &|id| tc.resolve(id));
    let r = lean_render(rhs, &|id| tc.resolve(id));
    if qubitick_pattern::expr_norm_eq(lhs, rhs) {
        return Ok(format!("Eq.refl ({l})"));
    }
    match just {
        ChainJust::Rfl => bail!("rfl-justified row is not syntactically reflexive: {l} ≠ {r}"),
        ChainJust::Rewrite { refs } => {
            if refs.is_empty() {
                bail!("rewrite row ({l} → {r}) has no citation and the sides differ")
            }
            let mut tried: Vec<String> = Vec::new();
            for rf in refs {
                // ---- Local citation: hypothesis / IH / \equiv marker ----
                if let qubitick_model::CiteName::Local(v) = &rf.name {
                    let name = v.as_str(); // <--- Notice: no .0
                    match name {
                        "\\equiv" | "equiv" | "≡" => {
                            return Ok(format!("Eq.refl ({l})"));
                        }
                        "rev" => bail!(
                            "citation `[rev …]` reached the justifier as the bare \
                             name `rev` — the citation lexer in `crates/parse/src/` \
                             is dropping the wrapped name AND the `rev` prefix. Fix \
                             the lexer, not this function."
                        ),
                        hyp_name => {
                            // Now works perfectly with Option<Expr>
                            if let Some(hyp_ty) = lookup_hyp(env, hyp_name) {
                                if let Some(term) =
                                    justify_hypothesis(hyp_name, &hyp_ty, lhs, rhs, rf.rev, tc)
                                {
                                    return Ok(term);
                                }
                                tried.push(format!("{hyp_name} (hypothesis; does not match)"));
                                continue;
                            }
                            tried.push(format!("{hyp_name} (no such hypothesis in scope)"));
                            continue;
                        }
                    }
                }
                // ---- Axiom / theorem / definition citation ----
                let cite = crate::rewrite::cite_name(&rf.name);
                let Some(key) = cite_key(&rf.name) else {
                    tried.push(format!("{cite} (not an axiom line)"));
                    continue;
                };
                let cases = rules.all(&key);
                if cases.is_empty() {
                    tried.push(format!("{cite} (not in this module)"));
                    continue;
                }
                /* EVERY STATEMENT THE CITATION NAMES IS TRIED: a definition written as cases
                   is one citation over one equation per constructor, and the row matches
                   exactly one of them. */
                for rule in &cases {
                    if let Some(term) = justify_step(rule, lhs, rhs, rf.rev, tc) {
                        return Ok(term);
                    }
                }
                if let Some(term) = justify_multi(rules, refs, lhs, rhs, tc) {
                    return Ok(term);
                }
                let rules_text: Vec<String> = cases
                    .iter()
                    .map(|r| {
                        let (_, body) = crate::rules::strip_binders(&r.statement);
                        format!("`{}`", lean_render(&body, &|id| tc.resolve(id)))
                    })
                    .collect();
                tried.push(format!(
                    "{cite} (does not match; {} rule{})",
                    rules_text.join(" / "),
                    if rules_text.len() == 1 { " is" } else { "s are" }
                ));
            }
            bail!(
                "cannot justify rewrite ({l} → {r}) citing [{}]",
                tried.join(", ")
            )
        }
        ChainJust::Exact { term } => Ok(lean_render(term, &|id| tc.resolve(id))),
        ChainJust::Sym(_) => bail!("cannot synthesize an Eq.symm rewrite term for ({l} → {r})"),
    }
}

/// The table key a citation names: its kind, its TIER and its number — the id the corpus
/// wrote, so two tiers may number a node the same and each citation finds its own.
fn cite_key(name: &qubitick_model::CiteName) -> Option<CiteKey> {
    match name {
        qubitick_model::CiteName::AxiomLine { node, line } => Some(CiteKey::AxiomLine {
            node: *node,
            line: *line,
        }),
        qubitick_model::CiteName::DefId { tier, n } => Some(CiteKey::Definition {
            tier: tier.clone(),
            n: *n,
        }),
        qubitick_model::CiteName::TheoremId { tier, n } => Some(CiteKey::Theorem {
            tier: tier.clone(),
            n: *n,
        }),
        _ => None,
    }
}

/// Build the term `R.ax_<k> a b c` justifying `lhs = rhs`.
///
/// The axiom statement is stripped of its `∀` prefix and its left-hand side is
/// matched against `lhs`; the bound values are then passed in binder order.
/// When `rev` is set the citation is used in the opposite direction and the
/// result is wrapped in `@Eq.symm`.
/// Hole name standing for the rewritten position in a congruence lambda.
const HOLE: &str = "__q_hole";

/// A cited law ready to be applied: its two sides and the `∀` variables.
struct Law<'a> {
    rule: &'a crate::rules::AxRule,
    pat: Expr,
    tgt: Expr,
    vars: Vec<String>,
    rev: bool,
    /// ∧-projection tail for a theorem leaf (`((T.1.1.1) a b).1.1.2`).
    post: String,
    /// The substituted target under the CURRENT bindings — a definitional step
    /// closes by `Eq.refl` of this state.
    tgt_subst: Expr,
}

fn law_of(rule: &crate::rules::AxRule, rev: bool) -> Option<Law<'_>> {
    // Definitional rules are rewrites TOO: the union-definitional step
    // (`(𝔏 Δ ℛ) ∩-shape → 𝔏 ∪ ℛ`) only the definition can close.
    let (_vars, body) = crate::rules::strip_binders(&rule.statement);
    let Expr::Apply(head, args) = &body else {
        return None;
    };
    if head.primary != qubitick_model::EQ_SYM || args.len() != 2 {
        return None;
    }
    // The emitted class field binds ONLY the variables its body uses (see emit's
    // `reduce_field_statement`); the citation must use the SAME arity. So the Law's
    // variables are the body's free idents, not the axiom's full `∀ a b c` list
    // (whose unused trailing binders would over-apply the field).
    let vars = body_idents(&body);
    let (pat, tgt) = if rev {
        (args[1].clone(), args[0].clone())
    } else {
        (args[0].clone(), args[1].clone())
    };
    Some(Law {
        rule,
        pat: pat.clone(),
        tgt: tgt.clone(),
        vars,
        rev,
        post: rule.post.clone(),
        tgt_subst: tgt,
    })
}

/// Consistent binding of a law's two sides against a goal's two sides.
///
/// The law `p1 = p2` justifies `v1 = v2` when `p1` matches `v1` and `p2` matches
/// `v2` under one consistent substitution. Matching BOTH sides is essential: a
/// law like `a Δ a = ∅` used backwards to replace `∅` by `(a Δ b) Δ (a Δ b)`
/// only determines `a` from the goal's OTHER side.
fn bind_pair(p1: &Expr, v1: &Expr, p2: &Expr, v2: &Expr) -> Option<Vec<(String, Expr)>> {
    let mut b = qubitick_pattern::bind_pat(p1, v1)?;
    for (k, v) in qubitick_pattern::bind_pat(p2, v2)? {
        match b.iter().find(|(n, _)| *n == k) {
            Some((_, e)) if !qubitick_pattern::expr_norm_eq(e, &v) => return None,
            Some(_) => {}
            None => b.push((k, v)),
        }
    }
    if qubitick_pattern::expr_norm_eq(&qubitick_pattern::expr_subst(p2, &b), v2) {
        Some(b)
    } else {
        None
    }
}

fn law_term(
    law: &Law,
    bindings: &[(String, Expr)],
    reversed: bool,
    tc: &TermCtx,
) -> Option<String> {
    let mut rendered: Vec<String> = Vec::with_capacity(law.vars.len());
    for v in &law.vars {
        // A variable the match did not pin is taken to be the corpus's own
        // metavariable of the same name (the corpus and the laws share names).
        let bound = bindings
            .iter()
            .find(|(n, _)| n == v)
            .map(|(_, e)| e.clone())
            .unwrap_or_else(|| Expr::Var(v.clone()));
        // Composite bound values (e.g. `tick k`) must stay ONE argument: the
        // called law would otherwise re-associate (`TickAddComm m tick k`).
        let sv = qubitick_lean::render(&bound, &|id| tc.resolve(id));
        match &bound {
            Expr::Apply(_, _)
            | Expr::Bracket(_, _)
            | Expr::Binder(_, _, _)
            | Expr::Recursor(_, _)
            | Expr::Matrix(_) => rendered.push(format!("({sv})")),
            _ => rendered.push(sv),
        }
    }
    // A DEFINITIONAL step is the unfolding itself: `Eq.refl` of the resulting
    // state (Lean's kernel conversion validates the `≡`), exactly what the
    // direct justifier emits.
    if law.rule.definitional {
        let sv = qubitick_lean::render(&law.tgt_subst, &|id| tc.resolve(id));
        return Some(format!("Eq.refl ({sv})"));
    }
    let field = law.rule.head.clone();
    // A theorem LEAF carries its conjunction-projection tail AFTER the arguments
    // (`(T_BT_0_1.1.1.1 a b).1.1.2`); the head holds the path before the `∀`.
    // Without arguments the projections simply chain (`T.1` + `.1.1.2` = `T.1.1.1.2`).
    let core = match (&law.post[..], rendered.is_empty()) {
        ("", true) => field,
        ("", false) => format!("({field} {})", rendered.join(" ")),
        (post, true) => format!("{field}{post}"),
        (post, false) => format!("({field} {}).{post}", rendered.join(" ")),
    };
    Some(if reversed {
        format!("@Eq.symm _ _ _ ({core})")
    } else {
        core
    })
}

/// Rewrite `expr` at every position where `law.pat` matches.
///
/// Yields the rewritten expression together with a Lean term proving
/// `Eq expr new` — the law applied directly, or under `@congrArg` when the match
/// is at a proper subterm.
fn rewrite_all_walker(law: &Law, expr: &Expr, tc: &TermCtx) -> Vec<(Expr, String)> {
    let mut out = Vec::new();
    if let Some(b) = qubitick_pattern::bind_pat(&law.pat, expr) {
        let new = qubitick_pattern::expr_subst(&law.tgt, &b);
        if !qubitick_pattern::expr_norm_eq(&new, expr)
            && let Some(term) = law_term(law, &b, law.rev, tc)
        {
            out.push((new, term));
        }
    }
    // Reversed orientation: the law's other side matches here.
    if let Some(b) = qubitick_pattern::bind_pat(&law.tgt, expr) {
        let new = qubitick_pattern::expr_subst(&law.pat, &b);
        if !qubitick_pattern::expr_norm_eq(&new, expr)
            && let Some(term) = law_term(law, &b, !law.rev, tc)
        {
            out.push((new, term));
        }
    }
    // Descend one level, closing the step by congruence.
    if let Expr::Apply(h, args) = expr {
        for i in 0..args.len() {
            for (new_arg, step) in rewrite_all_walker(law, &args[i], tc) {
                let mut after = args.clone();
                after[i] = new_arg;
                let mut hole_args = args.clone();
                hole_args[i] = Expr::Var(HOLE.to_string());
                let hole_ctx = Expr::Apply(h.clone(), hole_args);
                out.push((
                    Expr::Apply(h.clone(), after),
                    format!(
                        "@congrArg _ _ _ _ (fun {HOLE} => {}) ({step})",
                        lean_render(&hole_ctx, &|id| tc.resolve(id))
                    ),
                ));
            }
        }
    }
    out
}


/// Every one-step rewrite of `expr` under `law`, as (successor, Lean term).
///
/// UNION of two generators, deliberately:
///   * `rewrite_all_walker` — the original positional descent. Where it succeeds it
///     produces the term the rest of the pipeline was tuned against.
///   * the shared `engine::try_rewrite` — reads a law's metavariables off whichever
///     side constrains them, so it reaches sites the walker cannot (a reverse
///     citation whose determining side is a bare nullary, and associativity
///     reshaping a nested operator).
///
/// Neither dominates: routing `justify_multi` through the engine ALONE measured
/// built 128 -> 127, and the walker alone leaves the sites above unreachable. The
/// search needs both, so this concatenates them and drops duplicates by rendered
/// term. Order puts the walker first so existing successes are unchanged.
fn rewrite_all(law: &Law, expr: &Expr, tc: &TermCtx) -> Vec<(Expr, String)> {
    let mut out = rewrite_all_walker(law, expr, tc);
    let rule =
        crate::diff::RewriteRule::new(law.pat.clone(), law.tgt.clone(), law.rule.head.clone());
    for (next, step) in crate::engine::try_rewrite(expr, &rule) {
        let Some(core) = law_term(law, &step.binds, step.reversed, tc) else {
            continue;
        };
        let term = if step.pos.is_empty() {
            core
        } else {
            let ctx_expr =
                qubitick_pattern::replace_at(expr, &step.pos, Expr::Var(HOLE.to_string()));
            format!(
                "@congrArg _ _ _ _ (fun {HOLE} => {}) ({core})",
                lean_render(&ctx_expr, &|id| tc.resolve(id))
            )
        };
        if !out
            .iter()
            .any(|(e, _)| qubitick_pattern::expr_norm_eq(e, &next))
        {
            out.push((next, term));
        }
    }
    out
}

/// Expand non-ring atoms once on both sides, then retry the ring planner.
///
/// A row like `𝔏(t) ∩ 𝔏(^+(t)) = 𝔏(t) Δ (𝔏(t) ∩ ℛ(t)) Δ (𝔏(t) ∩ ℛ(t))` is an
/// identity of the ring only AFTER `𝔏(^+(t))` is unfolded by its axiom. The
/// planner cannot do that itself (its vocabulary is the ring cell), and the
/// breadth-first search explodes on the ambient pool before reaching depth 3.
/// Expanding each non-ring atom once, at every position it occurs, collapses the
/// distance to a single planner call.
fn expand_atoms_once(
    lhs: &Expr,
    rhs: &Expr,
    laws: &[Law],
    render: &dyn Fn(&Expr) -> String,
    l: &str,
    r: &str,
    tc: &TermCtx,
) -> Option<String> {
    // DISABLED (round 4 measurement): this eager expansion hangs the row check on
    // T.BT.0.1 — the QB_DEBUG_ROWS trace prints "ring_term: plan failed" and then
    // never prints again, so the walk below never returns. Its composition is also
    // incomplete: `middle` is computed and never spliced into the returned term,
    // and `rsteps` is discarded, so even a successful plan could not emit an honest
    // chain. Answer None until both are repaired; the bounded BFS below then runs
    // exactly as it did before this function existed.
    if !std::env::var("QB_ENABLE_ATOM_EXPANSION").is_ok() {
        return None;
    }
    // A law is an "atom expansion" when its pattern is a single application whose
    // head is not a ring connective — i.e. it rewrites a named atom to a body.
    let is_ring = |e: &Expr| -> bool {
        let Expr::Apply(h, _) = e else { return false };
        matches!(tc.resolve(h.primary).as_str(), "cap_fn" | "Delta_fn" | "emptyset" | "union")
    };
    let expansions: Vec<&Law> = laws
        .iter()
        .filter(|law| match &law.pat {
            Expr::Apply(_, args) => !args.is_empty() && !is_ring(&law.pat),
            _ => false,
        })
        .collect();
    if expansions.is_empty() {
        return None;
    }
    let mut changed = false;
    let mut rewrite_side = |side: &Expr| -> (Expr, Vec<(Expr, Expr, String)>) {
        let mut steps: Vec<(Expr, Expr, String)> = Vec::new();
        let mut cur = side.clone();
        for law in &expansions {
            // find a position whose subterm matches the law pattern
            let mut pos: Vec<usize> = Vec::new();
            loop {
                let probe = at(&cur, &pos);
                if let Some(binds) = qubitick_pattern::bind_pat(&law.pat, &probe) {
                    let next = qubitick_pattern::expr_subst(&law.tgt, &binds);
                    if !qubitick_pattern::expr_norm_eq(&next, &probe) {
                        if let Some(core) = law_term(law, &binds, law.rev, tc) {
                            let term = if pos.is_empty() {
                                core
                            } else {
                                let hole_ctx = qubitick_pattern::replace_at(
                                    &cur,
                                    &pos,
                                    Expr::Var(HOLE.to_string()),
                                );
                                format!(
                                    "@congrArg _ _ _ _ (fun {HOLE} => {}) ({core})",
                                    lean_render(&hole_ctx, &|id| tc.resolve(id))
                                )
                            };
                            let full = qubitick_pattern::replace_at(&cur, &pos, next.clone());
                            steps.push((cur.clone(), full.clone(), term));
                            cur = full;
                            changed = true;
                        }
                    }
                    break;
                }
                // advance position: descend into the first subterm with room
                let next_pos = advance_pos(&cur, &pos);
                match next_pos {
                    Some(p) => pos = p,
                    None => break,
                }
            }
        }
        (cur, steps)
    };
    let (lhs2, lsteps) = rewrite_side(lhs);
    let (rhs2, rsteps) = rewrite_side(rhs);
    if !changed {
        return None;
    }
    // retry the ring planner on the expanded sides
    let plan_rules: Vec<(String, crate::diff::RewriteRule)> = laws
        .iter()
        .map(|law| {
            (
                String::new(),
                crate::diff::RewriteRule::new(law.pat.clone(), law.tgt.clone(), None::<String>),
            )
        })
        .collect();
    let middle = ring_term(&lhs2, &rhs2, laws, &plan_rules, render, &render(&lhs2), &render(&rhs2), tc)?;
    // compose: lhs ->(expansions)-> lhs2 ->(ring)-> rhs2 <-(expansions)- rhs
    let mut acc = String::new();
    for (from, to, term) in &lsteps {
        acc = if acc.is_empty() {
            term.clone()
        } else {
            format!(
                "@Eq.trans _ ({}) ({}) ({}) ({acc}) ({term})",
                render(from),
                render(to),
                render(&lhs2)
            )
        };
    }
    let _ = (l, r, &rsteps);
    Some(acc)
}

/// Next depth-first position in a term, or `None` when the walk is exhausted.
fn advance_pos(e: &Expr, pos: &[usize]) -> Option<Vec<usize>> {
    let mut p = pos.to_vec();
    loop {
        let here = at(e, &p);
        let n = match &here {
            Expr::Apply(_, args) => args.len(),
            Expr::Binder(_, _, _) => 1,
            Expr::Vector(v) => v.len(),
            _ => 0,
        };
        if n == 0 {
            if p.is_empty() {
                return None;
            }
            let last = p.pop().unwrap();
            // move to the next sibling
            loop {
                let parent = at(e, &p);
                let pn = match &parent {
                    Expr::Apply(_, args) => args.len(),
                    Expr::Binder(_, _, _) => 1,
                    Expr::Vector(v) => v.len(),
                    _ => 0,
                };
                if last + 1 < pn {
                    p.push(last + 1);
                    return Some(p);
                }
                if p.is_empty() {
                    return None;
                }
                let _ = p.pop();
                if p.is_empty() {
                    return None;
                }
                return advance_pos(e, &p);
            }
        }
        p.push(0);
        return Some(p);
    }
}

/// Close `lhs = rhs` by composing the cited laws (bounded breadth-first search).
///
/// The corpus frequently justifies one row with several laws — e.g.
/// `[\ulcornerA1.4 a\urcorner, A1.1]` substitutes an instance of `a Δ a = ∅` and
/// then reassociates. Each hop is a real term, composed with `@Eq.trans`.
fn justify_multi(
    rules: &crate::rules::RuleTable,
    refs: &[qubitick_model::JustRef],
    lhs: &Expr,
    rhs: &Expr,
    tc: &TermCtx,
) -> Option<String> {
    const MAX_DEPTH: usize = 4;
    const MAX_STEPS: usize = 6000;
    // OWNED for the length of the function: a law borrows the rule it came from, and a rule
    // fetched for a citation that names no tier is gathered from every tier that numbers it.
    let mut owned: Vec<(crate::rules::AxRule, bool)> = Vec::new();
    for r in refs {
        if let Some(key) = cite_key(&r.name) {
            for rule in rules.all(&key) {
                owned.push((rule, r.rev));
            }
        }
    }
    /* THE AMBIENT AXIOM LAWS: a row that cites an axiom line may ALSO step with
       the OTHER axioms' equations — the corpus cites the construction (`A3.1`,
       `D.BT.0.4`) and lets the ring algebra of `A1` stay implicit (the same
       ambient the row check applies). Without it the emission of `𝔏 Δ (ℛ ∩
       (𝒦 Δ 𝔏)) = (𝔏 Δ ℛ) Δ (ℛ ∩ 𝔏)` — distribution and regrouping under `[A3.1,
       D.BT.0.4]` — has no law to distribute with. */
    if refs
        .iter()
        .any(|r| matches!(r.name, qubitick_model::CiteName::AxiomLine { .. }))
    {
        let mut present: Vec<String> = owned
            .iter()
            .filter_map(|(r, _)| if r.head.is_empty() { None } else { Some(r.head.clone()) })
            .collect();
        for rule in rules.ambient() {
            if !present.contains(&rule.head) {
                present.push(rule.head.clone());
                owned.push((rule, false));
            }
        }
    }
    let laws: Vec<Law> = owned
        .iter()
        .filter_map(|(rule, rev)| law_of(rule, *rev))
        .collect();
    if laws.is_empty() {
        return None;
    }
    let render = |e: &Expr| lean_render(e, &|id| tc.resolve(id));
    let l = render(lhs);
    let r = render(rhs);

    if std::env::var("QB_DEBUG_ROWS").is_ok() {
        let heads: Vec<String> = laws.iter().map(|x| x.rule.head.clone()).collect();
        eprintln!("jm: {} laws {:?}", laws.len(), heads);
    }

    /* THE RING COMPUTATION CLOSES FIRST. A row like `(q Δ a Δ c) ∩ (q Δ a Δ b) =
       (q ∩ q) Δ (a ∩ a) Δ ∅` expands, collapses and cancels in a fixed sequence —
       the breadth-first search below both fails to reach it AND explodes on its
       distribution states (measured: 15 s of frontier for a row the planner
       closes in 12 ms). The planner replays only the CITED laws as a real
       `@Eq.trans` chain, so an emission is still within the row's evidence. */
    let plan_rules: Vec<(String, crate::diff::RewriteRule)> = laws
        .iter()
        .map(|law| {
            (
                String::new(),
                crate::diff::RewriteRule::new(law.pat.clone(), law.tgt.clone(), None::<String>),
            )
        })
        .collect();
    if let Some(term) = ring_term(lhs, rhs, &laws, &plan_rules, &render, &l, &r, tc) {
        return Some(term);
    }
    /* NON-RING ATOM EXPANSION. A row whose two sides are equal only after an
       axiom-defined atom is unfolded — `𝔏(^+(t)) = 𝔏(t) Δ (ℛ(t) ∩ (𝒦 Δ 𝔏(t)))`,
       cited as `[A3.1]` — cannot be closed by the ring planner: the planner
       rewrites with the ring connectives (Δ, ∩, ∅) and `𝔏(^+(t))` is not one.
       The breadth-first search below CAN apply the law, but only at depth 1;
       with the ambient 29-law pool its frontier explodes before it reaches a
       depth-3 path. So expand every non-ring atom ONCE, eagerly, then retry the
       planner on the expanded sides. The expansion is a cited law applied by
       congruence, so the emitted chain stays inside the row's evidence. */
    if let Some(term) = expand_atoms_once(lhs, rhs, &laws, &render, &l, &r, tc) {
        return Some(term);
    }
    if std::env::var("QB_DEBUG_ROWS").is_ok() {
        eprintln!("jm: ring plan failed; BFS starts");
    }

    let mut visited: std::collections::HashSet<String> = std::collections::HashSet::new();
    visited.insert(l.clone());
    let mut queue: std::collections::VecDeque<(Expr, String, usize)> =
        std::collections::VecDeque::new();
    queue.push_back((lhs.clone(), String::new(), 0));
    let mut steps = 0usize;
    while let Some((cur, term, depth)) = queue.pop_front() {
        if depth >= MAX_DEPTH {
            continue;
        }
        for law in &laws {
            for (next, step) in rewrite_all(law, &cur, tc) {
                let n = render(&next);
                if !visited.insert(n.clone()) {
                    continue;
                }
                steps += 1;
                if steps > MAX_STEPS {
                    if std::env::var("QB_DEBUG_ROWS").is_ok() {
                        eprintln!("jm: hit {MAX_STEPS} steps at depth {depth} cur {:?}", cur);
                    }
                    return None;
                }
                let composed = if term.is_empty() {
                    step
                } else {
                    format!(
                        "@Eq.trans _ ({l}) ({}) ({n}) ({term}) ({step})",
                        render(&cur)
                    )
                };
                if qubitick_pattern::expr_norm_eq(&next, rhs) {
                    return Some(composed);
                }
                queue.push_back((next, composed, depth + 1));
            }
        }
    }
    None
}

/// Compose the ring normal-form plan as ONE `@Eq.trans` chain: the left side to
/// the common normal form, the right side back down from it.
///
/// Every planned step is replayed through `rewrite_all` so each hop is a real
/// law-application term; `s1`/`s2` come from `ring::plan_ring`, which fired only
/// the laws in `laws`.
fn ring_term(
    lhs: &Expr,
    rhs: &Expr,
    laws: &[Law],
    plan_rules: &[(String, crate::diff::RewriteRule)],
    render: &dyn Fn(&Expr) -> String,
    l: &str,
    r: &str,
    tc: &TermCtx,
) -> Option<String> {
    if std::env::var("QB_DEBUG_ROWS").is_ok() {
        let heads: Vec<String> = laws.iter().map(|l| format!("{}[{}]{}", l.rule.head, l.rev, l.post)).collect();
        eprintln!("ring_term: {} laws {:?}", laws.len(), heads);
    }
    let (s1, s2) = match crate::ring::plan_ring(lhs, rhs, plan_rules) {
        Some(p) => p,
        None => {
            if std::env::var("QB_DEBUG_ROWS").is_ok() {
                eprintln!("ring_term: plan failed | {:?} -> {:?}", lhs, rhs);
            }
            return None;
        }
    };
    if std::env::var("QB_DEBUG_ROWS").is_ok() {
        eprintln!("ring_term: plan ok ({} + {} steps)", s1.len(), s2.len());
    }
    let mut cur = lhs.clone();
    let mut acc = String::new();
    for (step_idx, s) in s1.iter().enumerate() {
        if std::env::var("QB_DEBUG_ROWS").is_ok() {
            eprintln!(
                "  step {step_idx}: rule {} pos {:?} cur {:?}",
                s.rule, s.pos, cur
            );
        }
        let Some((next, step)) = replay_ring_step(laws, s, &cur, tc) else {
            if std::env::var("QB_DEBUG_ROWS").is_ok() {
                eprintln!(
                    "ring_term: REPLAY FAILED lhs-side step {step_idx} (rule {}, pos {:?}) cur {cur:?}",
                    s.rule, s.pos
                );
            }
            return None;
        };
        acc = if acc.is_empty() {
            step
        } else {
            format!("@Eq.trans _ ({l}) ({}) ({}) ({acc}) ({step})", render(&cur), render(&next))
        };
        cur = next;
    }
    let nf_expr = cur.clone();
    let mut cur2 = rhs.clone();
    let mut acc2 = String::new();
    for s in &s2 {
        let Some((next, step)) = replay_ring_step(laws, s, &cur2, tc) else {
            if std::env::var("QB_DEBUG_ROWS").is_ok() {
                eprintln!("ring_term: REPLAY FAILED rhs-side step {:?}", s);
            }
            return None;
        };
        acc2 = if acc2.is_empty() {
            step
        } else {
            format!("@Eq.trans _ ({r}) ({}) ({}) ({acc2}) ({step})", render(&cur2), render(&next))
        };
        cur2 = next;
    }
    // Both sides must reach the SAME literal normal form (the deterministic
    // strategy lands there when the equality holds); otherwise the row stays
    // unconfirmed rather than emit an ill-typed trans.
    if !qubitick_pattern::expr_norm_eq(&nf_expr, &cur2) || nf_expr != cur2 {
        return None;
    }
    let nf = render(&nf_expr);
    let left_empty = acc.is_empty();
    let right_empty = acc2.is_empty();
    let left = if left_empty {
        format!("Eq.refl ({l})")
    } else {
        acc
    };
    let right = if right_empty {
        format!("Eq.refl ({r})")
    } else {
        format!("@Eq.symm _ _ _ ({acc2})")
    };
    if left_empty && right_empty {
        return None; // unreachable: equal sides returned earlier
    }
    Some(if left_empty {
        right
    } else if right_empty {
        left
    } else {
        format!("@Eq.trans _ ({l}) ({nf}) ({r}) ({left}) ({right})")
    })
}

/// Replay one planned ring step: find the rewrite of `cur` under `laws[step.rule]`
/// that reproduces `step.next`, and return it with its Lean term.
fn replay_ring_step(
    laws: &[Law],
    step: &crate::ring::PlanStep,
    cur: &Expr,
    tc: &TermCtx,
) -> Option<(Expr, String)> {
    /* DIRECT REPLAY, not a second search. The planner already chose the law,
       the position and computed the successor; re-binding the law at exactly
       that position reproduces the successor deterministically, and the term is
       built the same way the breadth-first search builds them (a bare law term,
       or one closed by `@congrArg` when the rewrite sits at a proper subterm). */
    let law = laws.get(step.rule)?;
    let probe = at(cur, &step.pos);
    // a `rev` step matched the law's RIGHT side (the assoc rebalance), so it
    // binds there and produces the LEFT side; its term is the symm-wrapped law.
    let (pat, tgt) = if step.rev {
        (&law.tgt, &law.pat)
    } else {
        (&law.pat, &law.tgt)
    };
    let binds = match qubitick_pattern::bind_pat(pat, &probe) {
        Some(b) => b,
        None => {
            if std::env::var("QB_DEBUG_ROWS").is_ok() {
                eprintln!(
                    "  replay: BIND FAILED pos {:?} probe {:?} pat {:?} tgt {:?}",
                    step.pos, probe, law.pat, law.tgt
                );
            }
            return None;
        }
    };
    let next = qubitick_pattern::expr_subst(tgt, &binds);
    if !qubitick_pattern::expr_norm_eq(&next, &step.next) {
        if std::env::var("QB_DEBUG_ROWS").is_ok() {
            eprintln!(
                "  replay: NEXT MISMATCH pos {:?} got {:?} want {:?}",
                step.pos, next, step.next
            );
        }
        return None;
    }
    let core = law_term(law, &binds, step.rev ^ law.rev, tc)?;
    let term = if step.pos.is_empty() {
        core
    } else {
        let hole_ctx =
            qubitick_pattern::replace_at(cur, &step.pos, Expr::Var(HOLE.to_string()));
        format!(
            "@congrArg _ _ _ _ (fun {HOLE} => {}) ({core})",
            lean_render(&hole_ctx, &|id| tc.resolve(id))
        )
    };
    // the FULL rewritten state: the planned next sits at the planned position
    let full = qubitick_pattern::replace_at(cur, &step.pos, next.clone());
    Some((full, term))
}

/// Justify `lhs = rhs` with `rule`, directly or by congruence on a subterm.
///
/// Tries EVERY mismatched argument position, not just the first. A mismatch at
/// position 0 may be "phantom" (atom-identity noise) that the cited rule cannot
/// close, while a mismatch at position 1 can — e.g. T_BT_04's
/// `ml Δ ∅ → ml Δ ((a Δ b) Δ (a Δ b))` closes by A1.4 reversed at position 1.
fn justify_step(
    rule: &crate::rules::AxRule,
    lhs: &Expr,
    rhs: &Expr,
    rev: bool,
    tc: &TermCtx,
) -> Option<String> {
    if let Some(term) = instantiate_axiom(rule, lhs, rhs, rev, tc) {
        return Some(term);
    }
    // The SHARED engine, tried only where the positional path above cannot close the
    // row. It reads a law's metavariables off whichever side constrains them, so it
    // reaches rows positional matching cannot: a reverse citation whose site is a
    // bare nullary (`a Δ a = ∅` used backwards across `… Δ ∅`), and a law that
    // reshapes a nested operator (associativity).
    let engine = || justify_via_engine(rule, lhs, rhs, rev, tc);
    match (
        qubitick_pattern::expr_strip_parens(lhs),
        qubitick_pattern::expr_strip_parens(rhs),
    ) {
        (Expr::Apply(h1, a1), Expr::Apply(h2, a2))
            if h1.primary == h2.primary && a1.len() == a2.len() =>
        {
            for i in 0..a1.len() {
                if qubitick_pattern::expr_norm_eq(&a1[i], &a2[i]) {
                    continue;
                }
                // NOTE: previously this line used `?`, which aborted the whole
                // function on the first subterm the rule could not close. It must
                // continue to the next position.
                if let Some(inner) = justify_step(rule, &a1[i], &a2[i], rev, tc) {
                    let mut args = a1.clone();
                    args[i] = Expr::Var(HOLE.to_string());
                    let hole_ctx = Expr::Apply(h1.clone(), args);
                    return Some(format!(
                        "@congrArg _ _ _ _ (fun {HOLE} => {}) ({inner})",
                        lean_render(&hole_ctx, &|id| tc.resolve(id))
                    ));
                }
            }
            engine()
        }
        _ => engine(),
    }
}

/// Justify a row with the shared engine (`rewrite::engine::justify_with_law`).
fn justify_via_engine(
    rule: &crate::rules::AxRule,
    lhs: &Expr,
    rhs: &Expr,
    rev: bool,
    tc: &TermCtx,
) -> Option<String> {
    if rule.definitional {
        return None;
    }
    let (_vars, body) = crate::rules::strip_binders(&rule.statement);
    let Expr::Apply(head, args) = &body else {
        return None;
    };
    if head.primary != qubitick_model::EQ_SYM || args.len() != 2 {
        return None;
    }
    let render = |e: &Expr| lean_render(e, &|id| tc.resolve(id));

    // The corpus cites a law by its stated direction but often USES it the other
    // way round: `[A1.4]` (`a Δ a = ∅`) discharging a row that replaces `∅` by
    // `a Δ a`. Both directions are therefore tried; the citation's `rev` hint only
    // decides which is attempted first.
    for direction in [rev, !rev] {
        if let Some(t) = crate::engine::justify_with_law(
            lhs,
            rhs,
            &args[0],
            &args[1],
            &rule.head,
            direction,
            &render,
        ) {
            return Some(t);
        }
    }

    // (b) The law accounts for ONE CHANGED SUBTERM.
    //
    // Pass the SUBTERM PAIR to the row-level justifier rather than the whole row:
    // that is what lets it read the metavariables off the side that constrains them.
    // The canonical case is `a Δ a = ∅` used backwards — the row is `X Δ ∅` →
    // `X Δ (Δ ab ab)`, and `a` is pinned ONLY by the replacement `Δ ab ab` on the
    // right; matching the left subterm (`∅`) identifies nothing.
    for pos in positions(lhs) {
        if pos.is_empty() {
            continue;
        }
        let probe_l = at(lhs, &pos);
        let probe_r = at(rhs, &pos);
        if qubitick_pattern::expr_norm_eq(&probe_l, &probe_r) {
            continue;
        }
        // Only a single-position change is a congruence step.
        if !qubitick_pattern::expr_norm_eq(
            &crate::engine::subterm_replace(lhs, &pos, probe_r.clone()),
            rhs,
        ) {
            continue;
        }
        let mut found = None;
        for direction in [rev, !rev] {
            if let Some(t) = crate::engine::justify_with_law(
                &probe_l,
                &probe_r,
                &args[0],
                &args[1],
                &rule.head,
                direction,
                &render,
            ) {
                found = Some(t);
                break;
            }
        }
        let Some(inner) = found else {
            continue;
        };
        let ctx_expr = qubitick_pattern::replace_at(lhs, &pos, Expr::Var(HOLE.to_string()));
        return Some(format!(
            "@congrArg _ _ _ _ (fun {HOLE} => {}) ({inner})",
            render(&ctx_expr)
        ));
    }
    None
}

/// Every subterm position, root first.
fn positions(e: &Expr) -> Vec<Vec<usize>> {
    fn go(e: &Expr, path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        for (i, c) in e.children().iter().enumerate() {
            path.push(i);
            out.push(path.clone());
            go(c, path, out);
            path.pop();
        }
    }
    let mut out = vec![Vec::new()];
    go(e, &mut Vec::new(), &mut out);
    out
}

/// The subterm at `pos`.
fn at(e: &Expr, pos: &[usize]) -> Expr {
    let mut cur = e.clone();
    for i in pos {
        match cur.children().get(*i) {
            Some(c) => cur = (*c).clone(),
            None => return cur,
        }
    }
    cur
}

/// The free variables of `e`, in first-encountered order (via `expr_idents`).
fn body_idents(e: &Expr) -> Vec<String> {
    let mut out = Vec::new();
    qubitick_pattern::expr_idents(e, &mut out);
    out
}

fn instantiate_axiom(
    rule: &crate::rules::AxRule,
    lhs: &Expr,
    rhs: &Expr,
    rev: bool,
    tc: &TermCtx,
) -> Option<String> {
    let (_vars, body) = crate::rules::strip_binders(&rule.statement);
    let Expr::Apply(head, args) = &body else {
        return None;
    };
    if head.primary != qubitick_model::EQ_SYM || args.len() != 2 {
        return None;
    }
    // The law `pat = tgt` justifies `lhs = rhs` in one of two orientations:
    //   forward  — `pat` matches `lhs`, and instantiating `tgt` reproduces `rhs`;
    //   backward — `tgt` matches `lhs`, and instantiating `pat` reproduces `rhs`
    //              (the law is used in reverse, so the term is `@Eq.symm`-wrapped).
    let (lhs_pat, rhs_pat) = if rev {
        (&args[1], &args[0])
    } else {
        (&args[0], &args[1])
    };
    // Match the law's two sides against the goal's two sides, in both
    // orientations; `bind_pair` also pins variables that only one side mentions.
    let fwd = bind_pair(lhs_pat, lhs, rhs_pat, rhs);
    let bwd = if fwd.is_none() {
        bind_pair(rhs_pat, lhs, lhs_pat, rhs)
    } else {
        None
    };
    let (bindings, reversed) = match (fwd, bwd) {
        (Some(b), _) => (b, rev),
        (None, Some(b)) => (b, !rev),
        (None, None) => return None,
    };
    // A definitional step IS the unfolding, so Lean closes it by kernel
    // conversion: `Eq.refl lhs` has type `lhs = lhs`, accepted where the goal is
    // `lhs = rhs` because the cited `def` makes both sides definitionally equal.
    // If they are not, Lean rejects the file (fail-closed).
    if rule.definitional {
        return Some(format!(
            "Eq.refl ({})",
            qubitick_lean::render(lhs, &|id| tc.resolve(id))
        ));
    }
    // A field is emitted (see emit's `reduce_field_statement`) binding ONLY the
    // variables that occur in its equation body; proofs must cite it with the
    // SAME arity. `instantiate_axiom` therefore renders the body's free idents
    // (first-encountered order, as `expr_idents`), not the axiom's full `∀ a b c`
    // binder list (whose trailing unused binders would over-apply the field).
    if bindings.is_empty() && !body_idents(&body).is_empty() {
        return None;
    }
    let mut rendered: Vec<String> = Vec::new();
    for v in body_idents(&body) {
        let bound = bindings.iter().find(|(n, _)| *n == v).map(|(_, e)| e)?;
        // Parenthesise each bound term: an argument that IS a compound (e.g.
        // `cap (mathcal_R t) (lnot (mathfrak_L_fn t))`) must stay one argument,
        // not spill its glyphs into the field application. Without the parens a
        // law `∀ a b c, cap a (Delta b c) = ...` instantiated to `R.ax_6 cap
        // (mathcal_R t) (lnot ...)` parses `cap` as the first Prop argument.
        rendered.push(format!(
            "({})",
            qubitick_lean::render(bound, &|id| tc.resolve(id))
        ));
    }
    let field = rule.head.clone();
    let core = if rendered.is_empty() {
        field
    } else {
        format!("{field} {}", rendered.join(" "))
    };
    // A theorem leaf's projection tail attaches after the applied arguments
    // (`(T_BT_0_1.1.1.1 a b).1.1.2`); without arguments the paths chain.
    let core = if rule.post.is_empty() {
        core
    } else if rendered.is_empty() {
        format!("{core}{}", rule.post)
    } else {
        format!("({core}).{}", rule.post)
    };
    Some(if reversed {
        format!("@Eq.symm _ _ _ ({core})")
    } else {
        core
    })
}
#[allow(clippy::items_after_test_module)]
#[cfg(test)]
mod tests {
    use super::*;
    use qubitick_db::queries::SymbolRow;
    use qubitick_model::{AtomicComposite, ChainJust, CiteName, Expr, JustRef, StepRel};
    fn ctx() -> Ctx {
        Ctx::from_rows(
            "Era0/Strata0",
            vec![SymbolRow { facets: 0,
                id: 1,
                scope: "".into(),
                tex: "\\Delta".into(),
                display: "Δ".into(),
                lean_name: "Delta".into(),
                trigger: None,
                kind: "notation".into(),
                role: None,
                precedence: None,
                home_node: 1,
            elab: None,
            binder_kind: None,
            }],
        )
    }

    fn sym(id: u32) -> Expr {
        Expr::Sym(AtomicComposite::new(id))
    }

    /* A ONE-ROW CHAIN IS ITS ROW, and a two-row chain nests `@Eq.trans`.
     *
     * The wrapper used to be unconditional, which for a DEFINITIONAL row asked Lean to accept
     * `Eq.refl lhs` — type `lhs = lhs` — as an ARGUMENT of `@Eq.trans` typed `lhs = rhs`. Lean
     * performs that defeq unification from an expected type, not from an argument's type, so
     * the row was refused (`Type mismatch … Eq.trans (Eq.refl (oplus tau_0 (caret a)))
     * (Eq.refl (caret a))`). */
    #[test]
    fn a_one_row_chain_is_its_row_and_two_rows_nest_trans() {
        let ctx = ctx();
        let tc = TermCtx::new(&ctx);
        let env = Env::new();
        let one = ChainRow {
            line: 1,
            lhs: Some(sym(1)),
            rhs: sym(1),
            rel: StepRel::Eq,
            just: ChainJust::Rfl,
        };
        let out = compile_chain(&ctx, &tc, &env, std::slice::from_ref(&one), &crate::rules::RuleTable::new())
            .unwrap();
        assert!(!out.contains("@Eq.trans"), "one row needs no composition: {out}");
        assert!(out.contains("Delta"));

        let two = vec![
            one,
            ChainRow {
                line: 2,
                lhs: None,
                rhs: sym(1),
                rel: StepRel::Eq,
                just: ChainJust::Rfl,
            },
        ];
        let out = compile_chain(&ctx, &tc, &env, &two, &crate::rules::RuleTable::new()).unwrap();
        assert!(out.contains("@Eq.trans"), "two rows compose: {out}");
        assert!(out.contains("Delta"));
    }

    /// A CHAIN WITH NO ROWS IS NOT A PROOF.
    ///
    /// This test used to assert the opposite — `assert_eq!(out, "Eq.refl")` — and that
    /// assertion WAS the trap: the emitter wrote that text as `fun a => Eq.refl _`, so every
    /// unfinished theorem whose statement happened to be a definitional identity (`a Δ ∅ = a`
    /// unfolds to `a`) type-checked and the corpus reported it `verified`, with nothing proved.
    /// An admitted theorem is now an axiom of its own module (`crates/emit/src/theorem.rs`),
    /// and a chain with no rows is a caller bug.
    #[test]
    fn an_empty_chain_is_not_a_refl_proof() {
        let ctx = ctx();
        let tc = TermCtx::new(&ctx);
        let env = Env::new();
        let err = compile_chain(&ctx, &tc, &env, &[], &crate::rules::RuleTable::new())
            .expect_err("no rows must not compile");
        assert!(
            err.to_string().contains("no rows"),
            "the refusal names what is missing: {err}"
        );
    }

    #[test]
    fn rfl_on_equal_sides_emits_eq_refl() {
        let ctx = ctx();
        let tc = TermCtx::new(&ctx);
        let env = Env::new();
        let row = ChainRow {
            line: 1,
            lhs: Some(sym(1)),
            rhs: sym(1),
            rel: StepRel::Eq,
            just: ChainJust::Rfl,
        };
        let out = compile_chain(&ctx, &tc, &env, &[row], &crate::rules::RuleTable::new()).unwrap();
        // The composition wraps the reflexive sub-proof (`@Eq.trans ... (Eq.refl Delta) ...`),
        // and `Eq.refl` is emitted with its argument parenthesised. Assert the
        // property — a reflexive proof on `Delta` and nothing else — not the framing.
        assert!(out.contains("Eq.refl (Delta)"), "got {out}");
        assert!(!out.contains('['), "no citation may leak into the term: {out}");
    }

    #[test]
    fn rewrite_on_unequal_sides_fails_closed_without_leak() {
        // A rewrite that cannot be justified must fail the build with a real
        // diagnostic — never emit a placeholder that leaks `[A1.1]` into Lean.
        let ctx = ctx();
        let tc = TermCtx::new(&ctx);
        let env = Env::new();
        let row = ChainRow {
            line: 1,
            lhs: Some(sym(1)),
            rhs: sym(2),
            rel: StepRel::Eq,
            just: ChainJust::Rewrite {
                refs: vec![JustRef {
                    rev: false,
                    name: CiteName::AxiomLine { node: 1, line: 1 },
                    args: vec![],
                }],
            },
        };
        let err = compile_chain(&ctx, &tc, &env, &[row], &crate::rules::RuleTable::new())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("A1.1"),
            "diagnostic should name the citation, got {err}"
        );
        assert!(
            !err.contains("Eq.trans _ _ _ _"),
            "must not leak the old placeholder, got {err}"
        );
    }

    #[test]
    fn justifies_reverse_law_at_a_subterm() {
        // `a Δ a = ∅` (A1.4) used BACKWARDS to replace `∅` by `(a Δ b) Δ (a Δ b)`:
        // the variable `a` is only determined by matching the law's LHS against the
        // step's RIGHT-hand side, and the step sits under a shared `Δ` head.
        use qubitick_model::{Binder, BinderKind};
        let ctx = ctx();
        let tc = TermCtx::new(&ctx);
        let env = Env::new();
        let delta = |l: Expr, r: Expr| Expr::Apply(AtomicComposite::new(1), vec![l, r]);
        let law = Expr::Binder(
            BinderKind::Forall,
            vec![Binder {
                vars: vec!["a".into()],
                ty: sym(3),
            }],
            Box::new(Expr::Apply(
                AtomicComposite::new(qubitick_model::EQ_SYM),
                vec![delta(Expr::var("a"), Expr::var("a")), sym(4)],
            )),
        );
        let mut table = crate::rules::RuleTable::new();
        table.insert(1, 4, 3, law);
        let ab = delta(Expr::var("a"), Expr::var("b"));
        let ml = sym(5);
        let row = ChainRow {
            line: 1,
            lhs: Some(delta(ml.clone(), sym(4))),
            rhs: delta(ml, delta(ab.clone(), ab)),
            rel: StepRel::Eq,
            just: ChainJust::Rewrite {
                refs: vec![JustRef {
                    rev: false,
                    name: CiteName::AxiomLine { node: 1, line: 4 },
                    args: vec![],
                }],
            },
        };
        let out = compile_chain(&ctx, &tc, &env, &[row], &table).unwrap();
        assert!(
            out.contains("@Eq.symm") && out.contains("R.ax_3"),
            "expected a reversed axiom instantiation, got {out}"
        );
        assert!(
            out.contains("@congrArg"),
            "the rewrite is at a subterm, so it must be closed by congruence: {out}"
        );
    }

    #[test]
    fn justifies_definitional_cite_by_eq_refl() {
        // A citation `[D.BT.<n>]` resolves (via DefId) to a DEFINITION rule, which
        // is closed by `Eq.refl lhs` (Lean's kernel conversion validates the
        // definitional unfolding of lhs → rhs). Core of the whole D-cite path.
        use qubitick_model::{Binder, BinderKind};
        let ctx = ctx();
        let tc = TermCtx::new(&ctx);
        let env = Env::new();
        // `lnot a = mathbb_1 Δ a` as a definitional rule under division 2
        // (Node.BT.02 => D.BT.02).
        let sema = Expr::Binder(
            BinderKind::Forall,
            vec![Binder {
                vars: vec!["a".into()],
                ty: sym(3),
            }],
            Box::new(Expr::Apply(
                AtomicComposite::new(qubitick_model::EQ_SYM),
                vec![Expr::Sym(AtomicComposite::new(6)), sym(7)],
            )),
        );
        let mut table = crate::rules::RuleTable::new();
        table.insert_definition("", 2, sema);
        let row = ChainRow {
            line: 1,
            lhs: Some(Expr::Sym(AtomicComposite::new(6))),
            rhs: sym(7),
            rel: StepRel::Eq,
            just: ChainJust::Rewrite {
                refs: vec![JustRef {
                    rev: false,
                    name: CiteName::DefId { tier: String::new(), n: 2 },
                    args: vec![],
                }],
            },
        };
        let out = compile_chain(&ctx, &tc, &env, &[row], &table).unwrap();
        // The justifier closes with `Eq.refl lhs` (the definitional unfolding); the
        // chain wrapper adds `@Eq.trans`, but the JUSTIFIER term must be `Eq.refl`.
        // `Eq.refl` is emitted with its argument parenthesised, so assert the
        // property (a definitional step is closed by reflexivity, not by a citation)
        // rather than the exact spelling.
        assert!(
            out.contains("Eq.refl (s6)"),
            "a definitional cite must close by Eq.refl, got {out}"
        );
    }
}

/// Fetch a hypothesis proposition from the environment by name.
///
/// Two possible `Env` APIs — pick the one that matches your `crates/rewrite/src/env.rs`:
///   * public field `hyps: Vec<(String, Expr)>` → the line below
///   * method `lookup(&self, &str) -> Option<&Expr>` → `env.lookup(name).cloned()`
fn lookup_hyp(env: &Env, name: &str) -> Option<Expr> {
    env.lookup(name)
}

/// Close `lhs = rhs` with a local hypothesis `hyp_name : hyp_ty`, at the root
/// or under a congruence.
///
/// Covers the `[h]`, `[hN]`, and induction-hypothesis `[^i]` cases (the latter
/// is stored in `env` as `ih` by `compile.rs`'s `ProofStep::Induction` arm).
/// Monomorphic hypotheses only; a hypothesis carrying its own `∀` binders would
/// need argument inference, so we fail closed rather than emit a wrong term.
fn justify_hypothesis(
    hyp_name: &str,
    hyp_ty: &Expr,
    lhs: &Expr,
    rhs: &Expr,
    rev: bool,
    tc: &TermCtx,
) -> Option<String> {
    let term_name = if hyp_name == "^i" { "ih" } else { hyp_name };
    let (binders, body) = crate::rules::strip_binders(hyp_ty);
    let Expr::Apply(head, args) = &body else {
        return None;
    };
    if head.primary != qubitick_model::EQ_SYM || args.len() != 2 {
        return None;
    }

    let (pat, tgt) = if rev {
        (&args[1], &args[0])
    } else {
        (&args[0], &args[1])
    };

    // A HYPOTHESIS ALSO PROVES AN EQUALITY UNDER A SHARED HEAD.
    //
    // `ih : a ⊕ τ_0 = a` is what closes the recursive case of an induction, but the row it
    // closes is `^+ (a ⊕ τ_0) = ^+ a` — the same step one constructor up, which is congruence
    // and not a root match. Without it no induction over a recursive carrier can be proved,
    // because the hypothesis only ever matches at the root.
    if let Some(term) = crate::diff::prove_eq_term(
        lhs,
        rhs,
        Some(&crate::diff::RewriteRule::new(
            pat.clone(),
            tgt.clone(),
            Some(term_name.to_string()),
        )),
        &|id| tc.resolve(id),
    )
    .ok()
    .filter(|t| t.contains(term_name))
    {
        return Some(term);
    }

    // Check root match
    if let Some(b) = qubitick_pattern::bind_pat(pat, lhs) {
        let new = qubitick_pattern::expr_subst(tgt, &b);
        if qubitick_pattern::expr_norm_eq(&new, rhs) {
            return Some(if rev {
                format!("@Eq.symm _ _ _ {term_name}")
            } else {
                term_name.to_string()
            });
        }
    }
    if let Some(b) = qubitick_pattern::bind_pat(tgt, lhs) {
        let new = qubitick_pattern::expr_subst(pat, &b);
        if qubitick_pattern::expr_norm_eq(&new, rhs) {
            return Some(if rev {
                term_name.to_string()
            } else {
                format!("@Eq.symm _ _ _ {term_name}")
            });
        }
    }

    // Subterm descent using rewrite_all (with expr_strip_parens!)
    let law = Law {
        rule: &crate::rules::AxRule {
            head: term_name.to_string(),
            statement: hyp_ty.clone(),
            definitional: false,
            post: String::new(),
        },
        pat: pat.clone(),
        tgt: tgt.clone(),
        vars: binders,
        rev,
        post: String::new(),
        tgt_subst: tgt.clone(),
    };

    let stripped_lhs = qubitick_pattern::expr_strip_parens(lhs);
    let stripped_rhs = qubitick_pattern::expr_strip_parens(rhs);

    for (next, step) in rewrite_all(&law, stripped_lhs, tc) {
        if qubitick_pattern::expr_norm_eq(&next, stripped_rhs) {
            return Some(step);
        }
    }
    None
}
