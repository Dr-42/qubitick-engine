//! Load corpus axiom/definition/theorem nodes back out of the database.
//!
//! A theorem is emitted in a module that must also declare the axiom classes it
//! depends on and the previously-proven THEOREMS it cites (Document 5 §6.2/§6.3).
//! Because the corpus is one node per file, these are reconstructed here from the
//! ingested corpus DB (`node_statements` + `exprs`) and prepended before emission.

use anyhow::Result;
use qubitick_ctx::Ctx;
use qubitick_db::cache::ExprCache;
use qubitick_db::hash::hash_symbol;
use qubitick_db::read::{get_node_list, reconstruct_expr};
use qubitick_model::{Axiom, Era, Node, NodeBase, NodeKind, PhysOrMath, Scope, Strata};
use qubitick_model::corpus::Facet;

use std::collections::HashMap;

/// A corpus definition recovered from the DB, with its corpus division index.
///
/// The index is the `nn` of a `D_BT_<nn>_` filename, i.e. the number a proof
/// citation `[D.BT.<nn>]` names.
pub struct LoadedDefinition {
    /// The tier the definition is numbered in (`D.BT.0.7` -> `BT.0`).
    pub tier: String,
    pub division: u32,
    pub node: Node,
}

/// Reconstruct every `Definition` node from the corpus DB, keyed by the division
/// index parsed out of its filename.
pub fn load_definition_nodes(
    conn: &qubitick_db::Db,
    ctx: &Ctx,
    _scope: &str,
) -> Result<Vec<LoadedDefinition>> {
    let sym_hashes: HashMap<u32, u128> = ctx
        .symbols()
        .map(|r| (r.id as u32, hash_symbol(&r.scope, &r.tex, &r.kind)))
        .collect();
    let hash_of = |id: u32| sym_hashes.get(&id).copied().unwrap_or(0);
    let cache = ExprCache::new();

    let scope = ctx.scope().to_string();
    // A definition is cited BY ITS DIVISION NUMBER (`[D.BT.04]`), and each era
    // numbers its own vocabulary from 1 — so the same division can exist in an
    // inherited era AND in the citing file's era (Era0 defines `D.BT.04 Tick`,
    // Era1 defines its own `D.QB.04`). The era's own definition answers; an
    // inherited one fills in only numbers the own era does not claim. Without this
    // the rule table was keyed blind to era, and the last one loaded won.
    let mut ordered: Vec<_> = get_node_list(conn)?
        .into_iter()
        .filter(|h| {
            h.node_type == NodeKind::Definition && node_visible(ctx.scope(), &h.era, h.strata)
        })
        .collect();
    ordered.sort_by_key(|h| format!("{}/Strata{}", h.era, h.strata) != scope);

    let mut out = Vec::new();
    let mut seen_symbols: std::collections::HashSet<u32> = std::collections::HashSet::new();
    // Claimed by (tier, number): two tiers number their definitions independently, so a
    // second `D.QB.0.1` is not the first `D.BT.0.1` seen again.
    let mut claimed_divisions: std::collections::HashSet<(String, u32)> =
        std::collections::HashSet::new();
    for header in ordered {
        // THE DB ROW IS THE AUTHORITY: `authored` is the number the header wrote and
        // `division` the tier it is numbered in, so a tiered corpus needs no filename
        // convention to be addressable.
        let Some(division) = header.authored.map(|a| a as u32).or_else(|| division_of_filename(&header.filename)) else {
            continue;
        };
        if !claimed_divisions.insert((header.division.clone(), division)) {
            continue; // a nearer era already owns this division number
        }
        let mut statements = Vec::new();
        let mut line = 0i64;
        while let Some(root) = qubitick_db::queries::statement_root(conn, header.id, line)? {
            let expr = reconstruct_expr(conn, &cache, root, &hash_of)?;
            statements.push((*expr).clone());
            line += 1;
        }
        // A definition's Sema is stored as the node's statement. A FORMATION has no
        // Sema — its content is its constructor list — so the glyph is the one the
        // node declares (the row whose home is this node and whose kind is a sort).
        let sema = statements.first().cloned();
        if sema.is_none() {
            let declared = ctx
                .symbols()
                .find(|r| r.home_node == header.id && r.kind == "formation")
                .map(|r| r.id as u32);
            let Some(symbol) = declared else {
                continue;
            };
            let Some((_, form)) = form_body_of(conn, symbol)? else {
                continue;
            };
            out.push(LoadedDefinition {
                tier: header.division.clone(),
                division,
                node: Node::Definition(qubitick_model::Definition {
                    base: NodeBase {
                        id: header.id as u32,
                        kind: NodeKind::Definition,
                        era: Era::Era0,
                        strata: Strata(0),
                        name: header.name.clone(),
                        req: Vec::new(),
                        derived: Vec::new(),
                        note: None,
                    },
                    symbol: qubitick_model::AtomicComposite::new(symbol),
                    extra_symbols: Vec::new(),
                    d_block: qubitick_model::DBlockIR {
                        kind: qubitick_model::SymbolKind::Formation,
                        sig: None,
                        form: Some(form),
                        ..Default::default()
                    },
                    tag: PhysOrMath::Math,
                }),
            });
            continue;
        }
        let sema = statements.first().cloned().expect("sema checked");
        // The defined glyph is the DEFININIENDUM's head. When the definiendum is a
        // compound (e.g. `e_1 \cap e_2`), the head is an OPERATOR that is NOT the
        // glyph being defined — skip it so it doesn't pollute `defined_names` and
        // evict `cap`/`Delta` from the frame (which broke theorem modules).
        let symbol = defined_symbol(ctx, &sema);
        // Skip operator-headed misparses, unidentifiable (symbol 0) glyphs, and
        // duplicate glyphs claimed by more than one definition.
        if is_operator_of_another_node(ctx, symbol, header.id)
            || symbol == 0
            || !seen_symbols.insert(symbol)
        {
            continue;
        }
        // THE FORM THE NODE DECLARED, not just its Sema. A definition loaded as
        // CONTEXT (every axiom and theorem module) has to arrive with the same shape
        // it has in its own file: a formation without its constructor list emits no
        // inductive, and the frame then types the corpus's carrier as `Prop`.
        let (kind, form) = match form_body_of(conn, symbol)? {
            Some((qubitick_model::SymbolKind::Formation, qubitick_model::FormBody::Formation(ctors))) => (
                qubitick_model::SymbolKind::Formation,
                qubitick_model::FormBody::Formation(ctors),
            ),
            Some((k, f)) => (k, f),
            None => (
                qubitick_model::SymbolKind::Notation,
                qubitick_model::FormBody::MacroExpr(sema),
            ),
        };
        out.push(LoadedDefinition {
            tier: header.division.clone(),
            division,
            node: Node::Definition(qubitick_model::Definition {
                base: NodeBase {
                    id: header.id as u32,
                    kind: NodeKind::Definition,
                    era: Era::Era0,
                    strata: Strata(0),
                    name: header.name.clone(),
                    req: Vec::new(),
                    derived: Vec::new(),
                    note: None,
                },
                symbol: qubitick_model::AtomicComposite::new(symbol),
                extra_symbols: Vec::new(),
                d_block: qubitick_model::DBlockIR {
                    kind,
                    sig: None,
                    form: Some(form),
                    ..Default::default()
                },
                tag: PhysOrMath::Math,
            }),
        });
    }
    Ok(out)
}

/// The D-block form a definition persisted, rebuilt from `form_bodies`.
///
/// `None` means the row predates the record or the definition has no form of its own,
/// and the caller keeps the Sema it reconstructed.
fn form_body_of(
    conn: &qubitick_db::Db,
    symbol: u32,
) -> Result<Option<(qubitick_model::SymbolKind, qubitick_model::FormBody)>> {
    use qubitick_model::{FormBody, SymbolKind};
    /// `form_kind`, the constructor list, the two bracket delimiters.
    type FormRow = (String, Option<String>, Option<String>, Option<String>);
    let row: Option<FormRow> = conn
        .query_row(
            "SELECT form_kind, ctors, open_delim, close_delim FROM form_bodies \
             WHERE symbol_id = ?1",
            rusqlite::params![symbol as i64],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .ok();
    let Some((kind, ctors, open, close)) = row else {
        return Ok(None);
    };
    Ok(Some(match kind.as_str() {
        "Formation" => {
            let list: Vec<qubitick_model::CtorDecl> = match ctors {
                Some(json) => serde_json::from_str(&json)?,
                None => Vec::new(),
            };
            (SymbolKind::Formation, FormBody::Formation(list))
        }
        "Bracket" => (
            SymbolKind::BracketFn,
            FormBody::Bracket(
                open.unwrap_or_default(),
                close.unwrap_or_default(),
            ),
        ),
        _ => return Ok(None),
    }))
}

/// The head symbol of a definition's definiendum.
///
/// `Eq(glyph args, body)` defines `glyph`; a non-equation Sema is taken at face
/// value.
/// Whether a definition's definiendum is headed by an operator that ANOTHER node
/// declares — so the node postulates something about two operands rather than
/// defining that operator.
///
/// `D.BT.43` declares `e_1` and writes `e_1 \cap e_2 = \varnothing`: the equation is
/// headed by `cap`, which another node declares, and no reading of `D.43` defines
/// it. `D.A.02` writes `a × b = a + a`: the head is the glyph THAT node declares,
/// so it is a definition and is kept. A head nothing declares is not an operator at
/// all, so it is not this rule's business.
///
/// This also refuses a `\land`-joined Sema (`D.BT.56`'s recursive tick operators),
/// whose definiendum cannot be named because the head is `\land` — the operator the
/// whole corpus is written with, declared by its own node.
fn is_operator_of_another_node(ctx: &Ctx, head: u32, node: i64) -> bool {
    let Some(row) = ctx.by_id(head as i64) else {
        return false;
    };
    row.home_node != node
        && (row.role.is_some() || ctx.has_facet(&row.tex, Facet::BinOp))
}

/// The head symbol of a definition's definiendum.
///
/// A Sema is `Eq(glyph args, body)` or `Iff(glyph args, body)`. The DEFINED glyph
/// is the head of the compound definiendum on the left — peel top-level `=`/`\leftrightarrow`
/// connectives into it. So `a \ne b \leftrightarrow …` defines `\ne` (not the
/// `\leftrightarrow` connective that only heads the equation).
/// THE GLYPH A `Sema:` DEFINES, through its cases.
///
/// A `Sema:` written as one body has its definiendum at the top. One written as CASES
/// (`(\tau_0 \oplus b = b) \land ((^+ a) \oplus b = ^+ (a \oplus b))`) has a conjunction at
/// the top, and its definiendum is the head of every section's left side. Reading only the
/// top gave `\land` — an operator another node declares — so the definition was skipped
/// and its `[D.5]` citation reached the rewriter with nothing to apply.
fn defined_symbol(ctx: &Ctx, sema: &qubitick_model::Expr) -> u32 {
    use qubitick_model::Expr;
    let mut heads: Vec<u32> = Vec::new();
    fn walk(ctx: &Ctx, e: &Expr, out: &mut Vec<u32>) {
        match e {
            Expr::Apply(h, args)
                if args.len() == 2
                    && h.primary != qubitick_model::EQ_SYM
                    && ctx
                        .by_id(i64::from(h.primary))
                        .is_some_and(|r| ctx.has_facet(&r.tex, Facet::Connective)) =>
            {
                walk(ctx, &args[0], out);
                walk(ctx, &args[1], out);
            }
            Expr::Apply(h, args) if h.primary == qubitick_model::EQ_SYM && args.len() == 2 => {
                if let Expr::Apply(dh, _) = &args[0] {
                    out.push(dh.primary);
                }
            }
            _ => {}
        }
    }
    walk(ctx, sema, &mut heads);
    // Every case must define the SAME operator; anything else is not this shape and the
    // ordinary peel gets its say.
    if !heads.is_empty() && heads.iter().all(|h| *h == heads[0]) {
        return heads[0];
    }
    definiendum_head(ctx, sema)
}

fn definiendum_head(ctx: &Ctx, sema: &qubitick_model::Expr) -> u32 {
    // The rule itself lives in `qubitick_model::corpus`, because the PARSER needs
    // the very same peel: a definition must resolve to one symbol id whether it is
    // rebuilt from the DB or parsed from its file.
    qubitick_model::corpus::definiendum_head(sema, |id| {
        ctx.by_id(id as i64)
            .is_some_and(|r| qubitick_model::format::is_iff(&r.tex))
    })
}

/// Whether a corpus node living at `EraN/StrataM` is visible to a file at `scope`
/// (DataSchema §2 via `Scope::visible_from`: own scope, ancestor, or same-era
/// earlier strata). Filters the context loaders so one era does not leak another.
pub(crate) fn node_visible(scope: &str, era: &str, strata: i64) -> bool {
    Scope(scope.to_string()).visible_from(&Scope(format!("{era}/Strata{strata}")))
}

/// The division index in a corpus filename such as `D_BT_02_Neg.qbit`.
/// THE EQUATIONS A `Sema:` CONTRIBUTES TO THE REWRITE TABLE — one per section.
///
/// A `Sema:` is one expression, and a citation to its node (`[D.5]`) is one citation. Written
/// as a body (`a \times b = a + a`) that is one equation, and the rewriter applies it as it
/// stands. Written as CASES over a declared carrier —
/// `(\tau_0 \oplus b = b) \land ((^+ a) \oplus b = ^+ (a \oplus b))` — it is one equation
/// per constructor, and a row over the operator matches exactly one of them. Registering the
/// conjunction registered a statement no row can apply, and every such row failed with
/// `cannot justify rewrite … citing [D.5 (not in this module)]`.
///
/// The split is by the SEMA's own separator, validated against the corpus's declarations: a
/// top-level head the corpus declares as a connective separates the cases. Anything else
/// (a single `=`-headed body) is returned whole, which is what every definition looked like
/// before cases existed.
pub fn definition_cases(ctx: &Ctx, whole: qubitick_model::Expr) -> Vec<qubitick_model::Expr> {
    use qubitick_model::Expr;
    // THE LINKING IFF IS NOT A SEPARATOR. A Sema may be written as a RELATIONAL
    // definition ((a) c= (b) <-> a ^ b = a), and that whole shape is ONE definition
    // of the relation: the iff is the declaration format's own token, not a
    // conjunction of two laws. Splitting it yields the halves `a c= b` and
    // `a ^ b = a`, and the second is a bad rewrite (see the retain below).
    if let Expr::Apply(h, args) = &whole {
        if args.len() == 2
            && ctx
                .by_id(i64::from(h.primary))
                .is_some_and(|r| qubitick_model::format::is_iff(&r.tex))
        {
            return vec![whole];
        }
    }
    fn split(ctx: &Ctx, e: &Expr, out: &mut Vec<Expr>) {
        match e {
            Expr::Apply(h, args)
                if args.len() == 2
                    && h.primary != qubitick_model::EQ_SYM
                    && ctx
                        .by_id(i64::from(h.primary))
                        .is_some_and(|r| ctx.has_facet(&r.tex, Facet::Connective)) =>
            {
                split(ctx, &args[0], out);
                split(ctx, &args[1], out);
            }
            other => out.push(other.clone()),
        }
    }
    let mut parts: Vec<Expr> = Vec::new();
    split(ctx, &whole, &mut parts);
    if parts.len() <= 1 {
        return vec![whole];
    }
    // Every case must be an EQUATION to become a rewrite. A connective other than a
    // conjunction can separate a Sema written as cases, but a non-equation half is
    // the declaration's own shape (a relation, an implication) and licensing a
    // rewrite from it is unsound: the right half of `(a) c= (b) <-> a ^ b = a`
    // registered `a ^ b -> a`, which is false for the ring and which the row search
    // applied forever (measured: 360 definitions finish in 9 s; adding D.BT.0.4 and
    // its linking iff hangs past 40 s). Drop such halves rather than license them.
    parts.retain(|p| {
        matches!(p, Expr::Apply(h, a) if h.primary == qubitick_model::EQ_SYM && a.len() == 2)
    });
    if parts.is_empty() {
        return vec![whole];
    }
    parts
}

pub fn division_of_filename(filename: &str) -> Option<u32> {
    let stem = filename.rsplit('/').next().unwrap_or(filename);
    // Skip the leading kind tag (`D_`, `T_`, `A_`) and the division tag
    // (`BT_`, `QB_`, ...) to the first digit run: `D_BT_02_Neg` -> 2,
    // `T_BT_01_DeltaComm` -> 1.
    let idx = stem.find(|c: char| c.is_ascii_digit())?;
    let digits: String = stem[idx..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// Reconstruct every `Axiom` node from the corpus DB, in node-id (ledger) order.
///
/// Statements are read back from `node_statements` line by line and rebuilt with
/// the hash-consing `reconstruct_expr`, so the axioms arrive with the same
/// structure they were ingested with.
pub fn load_axiom_nodes(conn: &qubitick_db::Db, ctx: &Ctx, _scope: &str) -> Result<Vec<Node>> {
    // Symbol id → build-independent hash, exactly as ingest computed them.
    let sym_hashes: HashMap<u32, u128> = ctx
        .symbols()
        .map(|r| (r.id as u32, hash_symbol(&r.scope, &r.tex, &r.kind)))
        .collect();
    let hash_of = |id: u32| sym_hashes.get(&id).copied().unwrap_or(0);

    let cache = ExprCache::new();
    let scope = ctx.scope().to_string();
    // Citations name the number the AUTHOR wrote (`[A4.2]` = axiom 4, statement 2),
    // and that number is only unique WITHIN a scope: Era0 has an A1, and so may a
    // later era. The file's own era answers first; an inherited era answers only for
    // numbers the own era does not claim. Keyed on the ledger ordinal instead (the
    // old behaviour) any insertion renumbered every axiom after it, and a citation
    // to a number that no longer existed still resolved — to the wrong axiom.
    let mut ordered: Vec<_> = get_node_list(conn)?
        .into_iter()
        .filter(|h| h.node_type == NodeKind::Axiom && node_visible(ctx.scope(), &h.era, h.strata))
        .collect();
    // stable: within each group the ledger order is kept
    ordered.sort_by_key(|h| format!("{}/Strata{}", h.era, h.strata) != scope);
    let mut claimed: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for header in ordered {
        let authored = header.authored.unwrap_or(header.id) as u32;
        if !claimed.insert(authored) {
            continue; // a nearer era already owns this number
        }
        let mut statements = Vec::new();
        let mut line = 0i64;
        // Statements are stored under consecutive line indices; stop at the first
        // gap (or use the recorded count when available).
        while let Some(root) = qubitick_db::queries::statement_root(conn, header.id, line)? {
            let expr = reconstruct_expr(conn, &cache, root, &hash_of)?;
            statements.push((*expr).clone());
            line += 1;
        }
        out.push(Node::Axiom(Axiom {
            base: NodeBase {
                id: authored,
                kind: NodeKind::Axiom,
                era: Era::Era0,
                strata: Strata(0),
                name: header.name.clone(),
                req: Vec::new(),
                derived: Vec::new(),
                note: None,
            },
            statements,
            tag: PhysOrMath::Math,
            falsify: None,
        }));
    }
    Ok(out)
}

/// A previously-proven theorem that a proof cites, keyed by its corpus division
/// index (the `nn` of `T_BT_<nn>`).
#[derive(Debug, Clone)]
pub struct CitedTheorem {
    /// The tier the theorem is numbered in (`T.HD.14.3` -> `HD.14`).
    pub tier: String,
    pub division: u32,
    pub name: String,
    pub statement: qubitick_model::Expr,
    /// The Lean module the theorem's own file becomes.
    ///
    /// A module that cites a theorem IMPORTS it — the cited `def` is the real one, so the
    /// citation applies it rather than assuming it. This is what replaced declaring
    /// `axiom <Name> : <statement>` in every module that cited it.
    pub module: String,
}

/// Reconstruct, from the DB, the theorem `division` (statement + name) so it can
/// be declared as an assumed lemma in a module that cites it.
pub fn load_theorem(
    conn: &qubitick_db::Db,
    ctx: &Ctx,
    _scope: &str,
    tier: &str,
    division: u32,
) -> Result<Option<CitedTheorem>> {
    let sym_hashes: std::collections::HashMap<u32, u128> = ctx
        .symbols()
        .map(|r| (r.id as u32, qubitick_db::hash::hash_symbol(&r.scope, &r.tex, &r.kind)))
        .collect();
    let hash_of = |id: u32| sym_hashes.get(&id).copied().unwrap_or(0);
    let cache = ExprCache::new();
    for header in get_node_list(conn)? {
        if header.node_type != NodeKind::Theorem {
            continue;
        }
        if !node_visible(ctx.scope(), &header.era, header.strata) {
            continue;
        }
        // THE DB ROW IS THE AUTHORITY, as in `load_definition_nodes`: `authored`
        // is the number the header wrote, so a TIERED corpus (`T.BT.0.1` with
        // tier `BT.0`) is addressable without a filename convention. The
        // filename fallback (`T_A_01_MulTwo` -> 1) covers a corpus whose header
        // numbers are not in the DB — measured: a tiered `T_T_BT_0_1_...` read
        // division 0 from the run "0" and every `[T.BT.0.1]` cite said
        // "not in this module".
        let Some(d) = header.authored.map(|a| a as u32).or_else(|| division_of_filename(&header.filename)) else {
            continue;
        };
        if d != division {
            continue;
        }
        // The tier the citation named, when it named one: two tiers number independently.
        if !tier.is_empty() && header.division != tier {
            continue;
        }
        let Some(root) = qubitick_db::queries::statement_root(conn, header.id, 0)? else {
            continue;
        };
        let expr = reconstruct_expr(conn, &cache, root, &hash_of)?;
        return Ok(Some(CitedTheorem {
            tier: header.division.clone(),
            division,
            name: header.name.clone(),
            statement: (*expr).clone(),
            module: crate::lake::module_name_of(&header.filename)
                .unwrap_or_else(|| format!("Qubitick.Corpus.theorem_{division}")),
        }));
    }
    Ok(None)
}

/// Collect the theorems a proof cites, as the `(tier, number)` each citation names, in order.
///
/// The tier is part of the citation (`[T.HD.14.3]`): two tiers number their theorems
/// independently, and a citation that names no tier carries an empty one.
pub fn cited_divisions(nodes: &[qubitick_model::Node]) -> Vec<(String, u32)> {
    use qubitick_model::{ChainJust, CiteName, Node, ProofStep};
    fn walk(steps: &[ProofStep], out: &mut Vec<(String, u32)>) {
        for step in steps {
            match step {
                ProofStep::Chain { rows } => {
                    for row in rows {
                        if let ChainJust::Rewrite { refs } = &row.just {
                            for r in refs {
                                if let CiteName::TheoremId { tier, n: div } = &r.name
                                    && !out.contains(&(tier.clone(), *div))
                                {
                                    out.push((tier.clone(), *div));
                                }
                            }
                        }
                    }
                }
                // A theorem's proof is frequently an INDUCTION whose case bodies
                // hold the citations. Scanning only top-level chains missed every
                // `[T.*]` inside a `\mu` block, so the cited theorem was never
                // loaded as a lemma and the row failed with
                // "T.10 (not in this module)".
                ProofStep::Induction { cases, .. } => {
                    for c in cases {
                        walk(&c.body, out);
                    }
                }
                ProofStep::Note { body, .. } => walk(body, out),
                ProofStep::Recursor { cases, .. } => {
                    for c in cases {
                        walk(&c.body, out);
                    }
                }
                ProofStep::Case { arms, .. } => {
                    for a in arms {
                        walk(&a.body, out);
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    for n in nodes {
        if let Node::Theorem(t) = n {
            walk(&t.proof, &mut out);
        }
    }
    out
}

/// The id a `.qbit` source's header states, as `(tier, number)` — `D.BT.0.7. Name` → (`BT.0`, 7).
///
/// The one reading of a header id: the parser's `split_tier`, so a header and a citation agree
/// about what a node is called without either learning the other's convention.
pub fn header_id(src: &str) -> Option<(String, u32)> {
    let header = src.lines().find(|l| {
        let t = l.trim();
        !t.is_empty() && !t.starts_with('%') && !t.starts_with('#') && !t.starts_with("//")
    })?;
    let id_part = header.split_whitespace().next()?;
    if !id_part.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(qubitick_parse::split_tier(id_part))
}
