//! The ring-normal-form planner: a deterministic normalizer for the corpus's
//! ring equations, used as the FALLBACK when bounded rewrite search cannot reach
//! a row's claim.
//!
//! `(q Δ a Δ c) ∩ (q Δ a Δ b) = (q ∩ q) Δ (a ∩ a)` is a COMPUTATION, not a
//! search: expanding the products, collapsing `q ∩ q` to `q` and `q ∩ a` to `∅`,
//! and dropping `∅`s is a fixed sequence of law applications no depth-bounded
//! frontier reaches. Every planned step is a REAL law application at a REAL
//! subterm — the planner only fires the laws it is given (the row's own
//! citations) — so a caller can replay the plan as a Lean term.
//!
//! This is not a decision procedure: it normalizes with a fixed strategy, and
//! `plan_ring` answers `None` when the two sides do not reach one form. A row
//! the planner cannot close stays `unconfirmed` — it never invents a step.

use qubitick_model::Expr;

use crate::diff::RewriteRule;
use qubitick_pattern::{bind_pat, expr_norm_eq, expr_subst, replace_at};

/// One planned law application: rewrite `rules[rule]`'s left side at `path`,
/// producing `next`.
#[derive(Debug, Clone)]
pub struct PlanStep {
    pub rule: usize,
    pub pos: Vec<usize>,
    pub next: Expr,
    /// The step applies the law BACKWARDS (the node matched the law's RIGHT
    /// side) — the replay must bind `to` and wrap the law term in `Eq.symm`.
    pub rev: bool,
}

/// Plan a derivation of `from = to` by normalizing both sides, or `None`.
///
/// On success, `(s1, s2)` are the steps that take `from` and `to` to one common
/// form. Both step lists apply laws FORWARD; a caller proves `to = nf` by
/// composing `s2` in reverse under `@Eq.symm`.
pub fn plan_ring(
    from: &Expr,
    to: &Expr,
    rules: &[(String, RewriteRule)],
) -> Option<(Vec<PlanStep>, Vec<PlanStep>)> {
    let zero = identify_zero(rules);
    let (nf1, s1) = normalize(from, rules, zero)?;
    let (nf2, s2) = normalize(to, rules, zero)?;
    if !expr_norm_eq(&nf1, &nf2) {
        return None;
    }
    Some((s1, s2))
}

/// The ring's zero: the nullary symbol on the right of the self-annihilation law
/// (`a Δ a = ∅`), which is also the target of the disjointness law and of
/// `a ∩ ∅ = ∅`. `None` when the given rules do not carry such a law.
fn identify_zero(rules: &[(String, RewriteRule)]) -> Option<u32> {
    for (_, r) in rules {
        let Expr::Apply(_h, args) = &r.from else { continue };
        if args.len() != 2 {
            continue;
        }
        let (Expr::Var(v1), Expr::Var(v2)) = (&args[0], &args[1]) else { continue };
        if v1 != v2 {
            continue;
        }
        if let Expr::Sym(s) = &r.to {
            return Some(s.primary);
        }
    }
    None
}

/// The KIND of a ring law, told apart by its pattern shape. The planner applies
/// ONLY laws it recognises, so no unrelated equation can fire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `op a a = a` — idempotence of the product.
    Idem,
    /// `op a a = 0` — self-annihilation of the sum.
    SelfNull,
    /// `op a 0 = 0` — absorbing zero on the right.
    ZeroRight,
    /// `op a 0 = a` — the sum's identity on the right (`a Δ ∅ = a`), or the
    /// product's unit (`a ∩ 𝒦 = a`).
    NullRight,
    /// `op 0 a = a` — the unit on the left (`𝒦 ∩ a = a`).
    NullLeft,
    /// `op e e' = 0` — disjointness.
    Disjoint,
    /// `op a b = op b a` — commutativity.
    Comm,
    /// `op a (op' b c) = op' (op a b) (op a c)` — distribution, op' the other
    /// operation.
    DistR,
    /// `op (op' a b) c = op' (op a c) (op b c)`.
    DistL,
    /// `op (op a b) c = op a (op b c)` — associativity, used only BACKWARDS to
    /// rebalance a right-nested sum into the canonical left-nested shape.
    AssocRL,
}

fn law_kind(r: &RewriteRule) -> Option<Kind> {
    use Expr as E;
    let E::Apply(h, args) = &r.from else { return None };
    if args.len() != 2 {
        return None;
    }
    let (a, b) = (&args[0], &args[1]);
    let is_var = |e: &Expr| matches!(e, E::Var(_));
    let head_eq = |t: &qubitick_model::AtomicComposite| t.primary == h.primary;
    match (a, b) {
        (E::Var(v1), E::Var(v2)) if v1 == v2 => match &r.to {
            E::Var(_) => Some(Kind::Idem),
            E::Sym(_) => Some(Kind::SelfNull),
            _ => None,
        },
        (E::Var(v1), E::Var(v2)) => match &r.to {
            E::Apply(t, ta)
                if head_eq(t)
                    && matches!(
                        ta.as_slice(),
                        [E::Var(w1), E::Var(w2)] if w1 == v2 && w2 == v1
                    ) =>
            {
                Some(Kind::Comm)
            }
            E::Sym(_) => Some(Kind::Disjoint),
            _ => None,
        },
        (E::Var(_), E::Sym(_)) => match &r.to {
            E::Var(_) => Some(Kind::NullRight),
            E::Sym(_) => Some(Kind::ZeroRight),
            _ => None,
        },
        (E::Sym(_), E::Var(_)) if matches!(&r.to, E::Var(_)) => Some(Kind::NullLeft),
        (E::Var(_), E::Apply(g, ga))
            if ga.len() == 2
                && ga.iter().all(is_var)
                && g.primary != h.primary
                && matches!(&r.to, E::Apply(t, ta) if t.primary == g.primary && ta.len() == 2) =>
        {
            Some(Kind::DistR)
        }
        (E::Apply(g, ga), E::Var(_))
            if ga.len() == 2
                && ga.iter().all(is_var)
                && g.primary != h.primary
                && matches!(&r.to, E::Apply(t, ta) if t.primary == g.primary && ta.len() == 2) =>
        {
            Some(Kind::DistL)
        }
        (E::Apply(g, ga), E::Var(_))
            if ga.len() == 2
                && g.primary == h.primary
                && matches!(&r.to, E::Apply(t, ta) if ta.len() == 2 && matches!(&ta[1], E::Apply(t2, ta2) if t2.primary == h.primary && ta2.len() == 2)) =>
        {
            Some(Kind::AssocRL)
        }
        _ => None,
    }
}

/// Normalize `e` by the fixed strategy, returning the normal form and every
/// step. `None` never occurs in practice (the strategy always terminates) but a
/// caller must treat an empty plan as "cannot close this row".
fn normalize(
    e: &Expr,
    rules: &[(String, RewriteRule)],
    zero: Option<u32>,
) -> Option<(Expr, Vec<PlanStep>)> {
    let mut cur = e.clone();
    let mut steps = Vec::new();
    const MAX_STEPS: usize = 4000;
    loop {
        if steps.len() >= MAX_STEPS {
            // A planner that keeps producing steps has found an oscillation
            // (expansion vs. reduction undoing one another). Fail closed — the
            // row stays unconfirmed rather than hang the check.
            if std::env::var("QB_DEBUG_ROWS").is_ok() {
                eprintln!("ring normalize: stalled after {MAX_STEPS} steps at {cur:?}");
            }
            return None;
        }
        // EXPANSION first: the leftmost-outermost product over a sum is
        // distributed, by the first distribution law that binds there.
        let mut expanded = false;
        'expand: for (i, pos) in positions(&cur).iter().enumerate() {
            let node = at(&cur, &pos);
            let Expr::Apply(h, a) = &node else { continue };
            if a.len() != 2 {
                continue;
            }
            if !matches!(&a[0], Expr::Apply(_, _)) && !matches!(&a[1], Expr::Apply(_, _)) {
                continue;
            }
            for (ri, (_, r)) in rules.iter().enumerate() {
                if !matches!(law_kind(r), Some(Kind::DistR) | Some(Kind::DistL)) {
                    continue;
                }
                if let Some(b) = bind_pat(&r.from, &node) {
                    let next = expr_subst(&r.to, &b);
                    if !expr_norm_eq(&next, &node) {
                        cur = replace_at(&cur, pos, next.clone());
                        steps.push(PlanStep {
                            rule: ri,
                            pos: pos.clone(),
                            next,
                            rev: false,
                        });
                        expanded = true;
                        break 'expand;
                    }
                }
            }
        }
        if expanded {
            continue;
        }
        // REDUCTION: the leftmost-outermost reducible node, by class priority —
        // idempotence and self-annihilation before the null-laws, disjointness
        // only between DIFFERENT arguments, commutativity only to move a zero.
        let mut reduced = false;
        'reduce: for pos in positions(&cur) {
            let node = at(&cur, &pos);
            let Expr::Apply(th, a) = &node else { continue };
            if a.len() != 2 {
                continue;
            }
            // (node, kind, rule-idx) candidates in priority order.
            let mut try_kind: Vec<Kind> = vec![
                Kind::Idem,
                Kind::SelfNull,
                Kind::ZeroRight,
                Kind::NullRight,
                Kind::NullLeft,
                Kind::Disjoint,
                Kind::Comm,
            ];
            for (ri, (_, r)) in rules.iter().enumerate() {
                let Some(kind) = law_kind(r) else { continue };
                if !try_kind.contains(&kind) {
                    continue;
                }
                // Gates.
                if kind == Kind::Disjoint {
                    // only two DIFFERENT ATOMIC arguments annihilate: the law is
                    // for the primitive events `e ≠ e' ⟹ e ∩ e' = ∅`, never for
                    // compound terms like `ℛ(t) ∩ 𝔏(t)`
                    let atom = |e: &Expr| matches!(e, Expr::Var(_) | Expr::Sym(_));
                    if expr_norm_eq(&a[0], &a[1]) || !atom(&a[0]) || !atom(&a[1]) {
                        continue;
                    }
                }
                if kind == Kind::Comm {
                    // only to carry a zero across (never reorder blindly)
                    let is_zero =
                        |e: &Expr| matches!(e, Expr::Sym(s) if zero == Some(s.primary));
                    if !is_zero(&a[0]) && !is_zero(&a[1]) {
                        continue;
                    }
                }
                if let Some(b) = bind_pat(&r.from, &node) {
                    // the bound arguments must be the DISTINCT terms the disjoint
                    // law means (a pattern may bind both vars to one term)
                    if kind == Kind::Disjoint
                        && let Expr::Apply(_, pa) = &r.from
                        && let (Expr::Var(v1), Expr::Var(v2)) = (&pa[0], &pa[1])
                        && let (Some(x), Some(y)) = (bind(&b, v1), bind(&b, v2))
                        && expr_norm_eq(x, y)
                    {
                        continue;
                    }
                    let next = expr_subst(&r.to, &b);
                    if !expr_norm_eq(&next, &node) {
                        cur = replace_at(&cur, &pos, next.clone());
                        steps.push(PlanStep {
                            rule: ri,
                            pos,
                            next,
                            rev: false,
                        });
                        reduced = true;
                        break 'reduce;
                    }
                }
            }
        }
        if !reduced {
            break;
        }
    }
    /* ROTATE: a right-nested sum is rebalanced into the canonical left-nested
       shape — associativity applied BACKWARDS only (`a Δ (b Δ c)` → `(a Δ b) Δ
       c`), so the comparison of two sides never depends on their nesting. A row
       like `𝔏 Δ (ℛ ∩ (𝒦 Δ 𝔏)) = (𝔏 Δ ℛ) Δ (ℛ ∩ 𝔏)` differs from its target
       ONLY by this step. */
    loop {
        let mut rotated = false;
        'rot: for pos in positions(&cur) {
            let node = at(&cur, &pos);
            let Expr::Apply(th, a) = &node else { continue };
            if a.len() != 2 || !matches!(&a[1], Expr::Apply(_, _)) {
                continue;
            }
            for (ri, (_, r)) in rules.iter().enumerate() {
                if law_kind(r) != Some(Kind::AssocRL) {
                    continue;
                }
                if let Some(b) = bind_pat(&r.to, &node) {
                    let next = expr_subst(&r.from, &b);
                    if !expr_norm_eq(&next, &node) {
                        cur = replace_at(&cur, &pos, next.clone());
                        steps.push(PlanStep {
                            rule: ri,
                            pos,
                            next,
                            rev: true,
                        });
                        rotated = true;
                        break 'rot;
                    }
                }
            }
        }
        if !rotated {
            break;
        }
    }
    Some((cur, steps))
}

/// Every subterm position, root first (pre-order).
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

/// One binding from a pattern match, by name.
fn bind<'a>(b: &'a [(String, Expr)], name: &str) -> Option<&'a Expr> {
    b.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qubitick_model::AtomicComposite;

    fn sym(id: u32) -> Expr {
        Expr::Sym(AtomicComposite::new(id))
    }
    fn var(n: &str) -> Expr {
        Expr::Var(n.into())
    }
    fn app(id: u32, args: Vec<Expr>) -> Expr {
        Expr::Apply(AtomicComposite::new(id), args)
    }
    // ids fixed for the test algebra: Δ=1, ∩=2, ∅=9, 𝒦=10, atoms 20..25
    const DELTA: u32 = 1;
    const CAP: u32 = 2;
    fn delta(a: Expr, b: Expr) -> Expr {
        app(DELTA, vec![a, b])
    }
    fn cap(a: Expr, b: Expr) -> Expr {
        app(CAP, vec![a, b])
    }
    fn empty() -> Expr {
        sym(9)
    }
    fn rules() -> Vec<(String, RewriteRule)> {
        vec![
            ("A1.1".into(), RewriteRule::new(delta(var("a"), empty()), var("a"), None)), // aΔ∅=a
            ("A1.1".into(), RewriteRule::new(delta(var("a"), var("a")), empty(), None)), // aΔa=∅
            ("A1.1".into(), RewriteRule::new(cap(var("a"), var("a")), var("a"), None)), // a∩a=a
            ("A1.1".into(), RewriteRule::new(cap(var("a"), var("b")), empty(), None)), // disjoint
            ("A1.1".into(), RewriteRule::new(cap(var("a"), delta(var("b"), var("c"))), delta(cap(var("a"), var("b")), cap(var("a"), var("c"))), None)),
            ("A1.1".into(), RewriteRule::new(cap(delta(var("a"), var("b")), var("c")), delta(cap(var("a"), var("c")), cap(var("b"), var("c"))), None)),
            ("A1.1".into(), RewriteRule::new(cap(var("a"), var("b")), cap(var("b"), var("a")), None)), // ∩comm (T.BT.0.1)
            ("A1.1".into(), RewriteRule::new(delta(var("a"), var("b")), delta(var("b"), var("a")), None)), // Δcomm
            ("A1.1".into(), RewriteRule::new(cap(var("a"), empty()), empty(), None)), // a∩∅=∅
            ("A1.1".into(), RewriteRule::new(cap(var("a"), sym(10)), var("a"), None)), // a∩𝒦=a
            ("A1.1".into(), RewriteRule::new(cap(sym(10), var("a")), var("a"), None)), // 𝒦∩a=a
        ]
    }
    // q=20 a=21 b=22 c=23 d=24 e=25
    fn q() -> Expr { sym(20) }
    fn a() -> Expr { sym(21) }
    fn b() -> Expr { sym(22) }
    fn c() -> Expr { sym(23) }
    fn d() -> Expr { sym(24) }
    fn e() -> Expr { sym(25) }

    #[test]
    fn the_six_edges_rows_plan() {
        let rs = rules();
        // row: (qΔaΔc) ∩ (qΔaΔb) = (q∩q) Δ (a∩a) Δ ∅
        let from = cap(
            delta(delta(q(), a()), c()),
            delta(delta(q(), a()), b()),
        );
        let to = delta(delta(cap(q(), q()), cap(a(), a())), empty());
        let plan = plan_ring(&from, &to, &rs).expect("the computation closes");
        // step 1 on the from side expands the outer product
        assert!(plan.0.len() > 4, "the expansion needs several steps: {:?}", plan.0.len());
        // every planned step must actually reproduce its `next` from the current
        // state under the named law
        let mut cur = from.clone();
        for s in &plan.0 {
            let law = RewriteRule::new(
                rs[s.rule].1.from.clone(),
                rs[s.rule].1.to.clone(),
                None::<String>,
            );
            let node = at(&cur, &s.pos);
            let b = bind_pat(&law.from, &node).expect("step pattern binds");
            let next = expr_subst(&law.to, &b);
            assert!(expr_norm_eq(&next, &s.next), "step replays");
            cur = replace_at(&cur, &s.pos, s.next.clone());
        }
        assert!(
            expr_norm_eq(
                &cur,
                &delta(delta(cap(q(), q()), cap(a(), a())), empty())
            ) || expr_norm_eq(&cur, &delta(q(), a())),
            "from side reaches its normal form: cur"
        );
        let mut cur2 = to.clone();
        for s in &plan.1 {
            let law = RewriteRule::new(
                rs[s.rule].1.from.clone(),
                rs[s.rule].1.to.clone(),
                None::<String>,
            );
            let node = at(&cur2, &s.pos);
            let b = bind_pat(&law.from, &node).expect("step pattern binds");
            let next = expr_subst(&law.to, &b);
            assert!(expr_norm_eq(&next, &s.next), "step replays");
            cur2 = replace_at(&cur2, &s.pos, s.next.clone());
        }
        assert!(expr_norm_eq(&cur, &cur2), "both sides reach one form");
    }

    #[test]
    fn idempotence_alone_closes() {
        let rs = rules();
        let plan = plan_ring(&cap(c(), c()), &c(), &rs).expect("idempotence");
        assert_eq!(plan.0.len(), 1);
        assert!(expr_norm_eq(&plan.0[0].next, &c()));
    }

    #[test]
    fn a_non_equal_pair_does_not_plan() {
        let rs = rules();
        // two DIFFERENT irreducible sums cannot be identified
        assert!(plan_ring(&delta(q(), a()), &delta(q(), b()), &rs).is_none());
    }
}