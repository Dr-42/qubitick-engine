//! Does this citation do this to this row?
//!
//! The corpus's proof rows are explicit citations, and an explicit reference can name the wrong
//! row. This is the question the row check asks (`crates/build/src/row_check.rs`): given the two
//! sides of a row and the citation the author wrote, does that equation turn the first into the
//! second? It lives HERE rather than in `autocite` because it is the same equation application
//! the rest of this crate compiles with — the citation is what `autocite` searches for, and what
//! `chain` composes.
//!
//! Three answers, because "no" is not enough: `Yes`, `No { reaches }` (the states the citation
//! DOES reach, so the author sees the difference), and `UnknownCite` (a citation this scope
//! cannot resolve — the build reports that one as an error, an editor wants it while typing).

use qubitick_model::Expr;

use crate::diff::RewriteRule;
use crate::engine::try_rewrite;

/// What the corpus makes of one written row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The citation does what the row claims (or, with no citation, the two sides are one
    /// expression up to the engine's normal form).
    Yes,
    /// It does not — and here is what it does instead, as `(state, cite)` pairs, so the author can
    /// see the difference rather than be told "no".
    No { reaches: Vec<Expr> },
    /// The row cites something the corpus does not have. The build reports this as an error
    /// (`crates/build/src/cites.rs`); the editor wants to say it while the author is typing.
    UnknownCite,
}

/// Whether the citation `cite` (or reflexivity, when there is none) turns `from` into `to`.
///
/// A citation may name an INSTANCE (`\ulcornerA1.1 b b a\urcorner`): the corpus writes those to
/// say which arguments the lemma is applied to, and the underlying equation is the same one, so
/// the instance is reduced to the name it wraps before the lookup.
pub fn justified(
    from: &Expr,
    to: &Expr,
    cite: Option<&str>,
    rules: &[(String, RewriteRule)],
) -> Verdict {
    let Some(cite) = cite else {
        return if qubitick_pattern::expr_norm_eq(from, to) {
            Verdict::Yes
        } else {
            Verdict::No { reaches: vec![] }
        };
    };
    let name = base_cite(cite);
    /* EVERY RULE THE NAME CARRIES, not the first: a conjunctive line's leaves are
       emitted under one citation (cite_rules), and a row may rewrite with any of
       them — the first match used to answer "does not match" while a later leaf
       (or a later directional application) reached the claim. */
    let matched: Vec<&RewriteRule> = rules
        .iter()
        .filter(|(c, _)| c == name)
        .map(|(_, r)| r)
        .collect();
    if matched.is_empty() {
        return Verdict::UnknownCite;
    }
    let mut reaches: Vec<Expr> = Vec::new();
    for rule in matched {
        for (next, _) in try_rewrite(from, rule) {
            if !qubitick_pattern::expr_norm_eq(&next, from) {
                reaches.push(next);
            }
        }
    }
    if reaches
        .iter()
        .any(|next| qubitick_pattern::expr_norm_eq(next, to))
    {
        Verdict::Yes
    } else if crate::ring::plan_ring(from, to, rules).is_some() {
        /* The row may be a ring COMPUTATION (expand, collapse, cancel) that no
           single law application reaches — the normal-form planner closes it with
           the same laws, or nothing does. */
        Verdict::Yes
    } else {
        Verdict::No { reaches }
    }
}

/// Whether a SEQUENCE of citations turns `from` into `to`.
///
/// A row may cite several equations — `[\ulcornerA1.4 a\urcorner, A1.1]` is a row that REGROUPS and
/// then rewrites — and the compiler composes them into one step. So the check has to compose them
/// too: checking only the first and calling the row unjustified is an over-claim about a row that
/// is fine, which is worse than saying nothing.
///
/// Bounded on purpose (this answers while an author types): at most one application per citation,
/// and a capped frontier.
pub fn justified_by_chain(
    from: &Expr,
    to: &Expr,
    cites: &[String],
    rules: &[(String, RewriteRule)],
) -> Verdict {
    /* THE RING COMPUTATION CLOSES FIRST. A row like `(q Δ a Δ c) ∩ (q Δ a Δ b) =
       (q ∩ q) Δ (a ∩ a) Δ ∅` is a COMPUTATION (expand, collapse, cancel) — the
       bounded search below not only fails to reach it, it EXPLODES on it: the
       distribution laws double the frontier at every layer (measured: 15 s for a
       row the planner closes in 12 ms). The planner fires only the laws in
       `rules` — the row's own citations — so a confirmation is still within the
       row's evidence; rows it cannot close fall through to the search. */
    if crate::ring::plan_ring(from, to, rules).is_some() {
        return Verdict::Yes;
    }
    if cites.is_empty() {
        return justified(from, to, None, rules);
    }
    if cites.len() == 1 {
        return justified(from, to, Some(&cites[0]), rules);
    }
    /* EVERY CITATION THAT CARRIES A LAW MUST RESOLVE: a row naming a law the corpus
       does not have is not "not justified", it is unanswerable. A citation that
       resolves to NO rewrite laws (`[D.BT.0.4]` names the `⊆`/`∪` sections, whose
       `⟺` half is a fact about the corpus, not a rewrite a chain row can step with)
       is skipped — it is a real citation, just not a step. */
    let mut any_resolved = false;
    for cite in cites {
        let name = base_cite(cite);
        if rules.iter().any(|(c, _)| c == name) {
            any_resolved = true;
        }
    }
    if !any_resolved {
        return Verdict::UnknownCite;
    }
    /* THE SEARCH POOL IS WHAT THE CALLER PASSED — the row check's construction
       (`selected` citations PLUS the ambient axiom algebra the corpus leaves
       implicit). Rebuilding the pool from the cite NAMES alone dropped the
       ambient, so `𝔏 Δ (ℛ ∩ (𝒦 Δ 𝔏)) = (𝔏 Δ ℛ) Δ (ℛ ∩ 𝔏)` under `[A3.1,
       D.BT.0.4]` — distribution and regrouping from A1, which the row does not
       cite — could never step. */
    let laws: Vec<&RewriteRule> = rules.iter().map(|(_, r)| r).collect();

    const FRONTIER_CAP: usize = 64;
    let mut frontier: Vec<Expr> = vec![from.clone()];
    let mut seen: Vec<Expr> = vec![from.clone()];
    /* A conjunctive citation is SEVERAL laws chained: `(a ∩ a) Δ (a ∩ a) → ∅`
       under `[A1.1]` applies `a ∩ a = a` then `a Δ a = ∅` — two applications of
       one citation. The depth bound is per-LAW, not per-citation. */
    for _ in 0..cites.len() * 2 {
        let mut next: Vec<Expr> = Vec::new();
        'round: for state in &frontier {
            for law in &laws {
                for (candidate, _) in try_rewrite(state, law) {
                    if qubitick_pattern::expr_norm_eq(&candidate, to) {
                        return Verdict::Yes;
                    }
                    if qubitick_pattern::expr_norm_eq(&candidate, from) {
                        continue;
                    }
                    if seen.iter().any(|s| qubitick_pattern::expr_norm_eq(s, &candidate)) {
                        continue;
                    }
                    seen.push(candidate.clone());
                    next.push(candidate);
                    // THE CAP MUST BOUND THE ROUND, so it has to leave BOTH loops.
                    // Breaking only the inner one made the cap inert: each of the
                    // frontier's states started a fresh 64, and the round grew
                    // multiplicatively. Measured on T.BT.0.1 row 4 before this fix:
                    // frontier 1 -> 64 -> 612, seen 677, and the next round never
                    // returned (28 laws x every position x a 677-entry quadratic
                    // scan per candidate, on terms the expansion laws keep growing).
                    if next.len() >= FRONTIER_CAP {
                        break 'round;
                    }
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    /* What it did reach, so the author sees the difference rather than a bare "no".
       (The ring normal-form planner already ran ahead of the search — see above.) */
    Verdict::No {
        reaches: seen
            .into_iter()
            .filter(|s| !qubitick_pattern::expr_norm_eq(s, from))
            .take(4)
            .collect(),
    }
}

/// The equation a citation names: `A1.1`, `D.BT.02`, `T.BT.44` — and, for an instance
/// (`\ulcornerA1.1 b b a\urcorner`), the name inside the corners.
pub fn base_cite(cite: &str) -> &str {
    let trimmed = cite.trim();
    if let Some(rest) = trimmed.strip_prefix(qubitick_model::format::CITE_OPEN) {
        let inner = rest
            .strip_suffix(qubitick_model::format::CITE_CLOSE)
            .unwrap_or(rest);
        return inner.split_whitespace().next().unwrap_or(inner.trim());
    }
    trimmed
}

#[cfg(test)]
mod tests {
    use super::*;
    use qubitick_model::AtomicComposite;

    fn sym(id: u32) -> Expr {
        Expr::Sym(AtomicComposite::new(id))
    }

    fn app(id: u32, args: Vec<Expr>) -> Expr {
        Expr::Apply(AtomicComposite::new(id), args)
    }

    /// The corpus's own shape, in miniature: `a Δ a -> ∅` and `a Δ ∅ -> a`.
    fn rules() -> Vec<(String, RewriteRule)> {
        vec![
            (
                "A1.3".to_string(),
                RewriteRule::new(app(1, vec![sym(2), sym(2)]), sym(3), None),
            ),
            (
                "A1.2".to_string(),
                RewriteRule::new(app(1, vec![sym(2), sym(3)]), sym(2), None),
            ),
        ]
    }

    #[test]
    fn a_row_is_justified_by_the_citation_it_names() {
        let from = app(1, vec![sym(2), sym(3)]);
        let to = sym(2);
        assert_eq!(justified(&from, &to, Some("A1.2"), &rules()), Verdict::Yes);
        // an instance names the same equation
        assert_eq!(
            justified(&from, &to, Some("\\ulcornerA1.2 a\\urcorner"), &rules()),
            Verdict::Yes
        );
        /* THE WRONG CITATION IS REFUSED, AND SAYS WHAT IT WOULD HAVE REACHED INSTEAD.
           A1.3 is `a Δ a = ∅`: applied to `a Δ ∅` it fires BACKWARDS (∅ is rewritten to `a Δ a`),
           which is a step, but not the step this row claims — so the verdict is `No`, carrying
           the state that citation does reach. That list is the whole value of the answer: the
           author sees the difference instead of being told "no". */
        match justified(&from, &to, Some("A1.3"), &rules()) {
            Verdict::No { reaches } => {
                assert_eq!(reaches.len(), 1, "the state A1.3 does reach: {reaches:?}");
                assert!(
                    !qubitick_pattern::expr_norm_eq(&reaches[0], &to),
                    "and it is not the one the row claims: {reaches:?}"
                );
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        // a citation that cannot fire AT ALL is the empty case of the same answer
        match justified(&sym(3), &sym(2), Some("A1.2"), &rules()) {
            Verdict::No { reaches } => assert!(reaches.is_empty(), "no Δ to rewrite: {reaches:?}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
        // a citation the corpus does not have is a third answer, not a "no"
        assert_eq!(justified(&from, &to, Some("A9.9"), &rules()), Verdict::UnknownCite);
    }

    #[test]
    fn a_row_with_no_citation_is_justified_by_being_the_same_expression() {
        assert_eq!(justified(&sym(2), &sym(2), None, &rules()), Verdict::Yes);
        assert_eq!(
            justified(&sym(2), &sym(3), None, &rules()),
            Verdict::No { reaches: vec![] }
        );
    }
}
