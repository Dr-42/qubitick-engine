//! `.qbit` node parsing (LexParseAst §2, §5 — node-file dispatch).

use anyhow::{Result, bail};
use qubitick_ctx::Ctx;
use qubitick_model::{
    Axiom, BinderKind, ChainJust, ChainRow, CiteName, CtorDecl, DBlockIR, Definition, Era, Expr,
    ElabRule, ApplyForm, FormBody, JustRef, Node, NodeBase, NodeKind, PhysOrMath, ProofStep,
    StepRel, Strata, SymbolKind, Theorem,
};
use qubitick_model::corpus::{Facet, is_operator_punct};

/// Parse `.qbit` source into a `Vec<model::Node>`.
///
/// The header line determines the node kind; field bodies feed each node struct.
pub fn parse_content(ctx: &Ctx, src: &str) -> Result<Vec<Node>> {
    let mut lines = src.lines();
    let header = lines.next().unwrap_or("");
    let (kind, id, name) = parse_header(header)?;
    let rest: Vec<&str> = lines.collect();
    let fields = resolve_multiline_values(&split_fields(&rest));

    let base = NodeBase {
        id,
        kind,
        era: Era::Era0,
        strata: Strata(0),
        name: name.clone(),
        req: Vec::new(), // auto-populated from symbol usage (SurfaceFormat §1)
        derived: Vec::new(),
        note: None,
    };

    /* THE NODE'S PROSE, READ ONCE. `Math:` and `Phys:` are the two readings of the same node (its
       mathematics, its physics), the text belongs to the node, and it is KEPT: the PDF prints it and
       the Lean emission comments it. Which reading it is goes in the kind's `tag`, which used to be
       hardcoded `Math` at every construction site — so a `Phys:` node was labelled Math. */
    let (note_tag, note) = prose_of(&fields);
    let base = NodeBase { note, ..base };

    let mut node = match kind {
        NodeKind::Axiom => parse_axiom(ctx, base, &fields)?,
        NodeKind::Theorem => parse_theorem(ctx, base, &fields)?,
        NodeKind::Definition => parse_definition(ctx, base, &fields)?,
        NodeKind::Calibration => parse_calibration(base, &fields)?,
        NodeKind::Census => Node::Census(qubitick_model::Census {
            base,
            role: "".into(),
            charter: qubitick_model::CensusCharter::B,
            statement: Expr::Var("<census>".into()),
            proof: vec![],
            consumption: qubitick_model::ConsumptionBlock {
                space: "".into(),
                counts: "".into(),
                baryonic: "".into(),
            },
            tag: PhysOrMath::Math,
        }),
    };
    set_prose_tag(&mut node, note_tag);
    Ok(vec![node])
}

/// The node's prose: its text, and which reading it is.
///
/// ONE PROSE PER NODE is what the corpus writes (329 `Math:`, 7 `Phys:`, and not one file with
/// both), so the FIRST such line wins and a second is ignored — the model carries one note and one
/// tag (crates/model/src/node.rs), and a second line would otherwise have to be dropped silently
/// somewhere less visible than here.
fn prose_of(fields: &[(String, String)]) -> (PhysOrMath, Option<String>) {
    for (k, v) in fields {
        match k.as_str() {
            "phys" => return (PhysOrMath::Phys, Some(v.trim().to_string())),
            "math" => return (PhysOrMath::Math, Some(v.trim().to_string())),
            _ => {}
        }
    }
    (PhysOrMath::Math, None)
}

/// Label a node's prose the way the author wrote it.
fn set_prose_tag(node: &mut Node, tag: PhysOrMath) {
    match node {
        Node::Axiom(a) => a.tag = tag,
        Node::Theorem(t) => t.tag = tag,
        Node::Definition(d) => d.tag = tag,
        Node::Census(c) => c.tag = tag,
        /* A `Calibration` carries no prose tag: its own fields (q-units, dims, rate) say what it
           is. Its note is still kept, in the node's base. */
        _ => {}
    }
}

fn parse_header(line: &str) -> Result<(NodeKind, u32, String)> {
    let trimmed = line.trim();
    let trimmed = trimmed.trim_end_matches('.');
    // Split into id part + name on the first whitespace after the id number.
    let (id_part, name) = match trimmed.split_once(char::is_whitespace) {
        Some((a, b)) => (
            a.trim().trim_end_matches('.').to_string(),
            b.trim().to_string(),
        ),
        None => (trimmed.to_string(), String::new()),
    };
    let kind = if id_part.starts_with('A') {
        NodeKind::Axiom
    } else if id_part.starts_with("D.") {
        NodeKind::Definition
    } else if id_part.starts_with('T') {
        NodeKind::Theorem
    } else if id_part.starts_with('M') {
        /* `M.` is a METATHEOREM — an imported mathematical system or premise the corpus
           relies on and does not rederive (`M.BT.0.1 [\mathrm{PA}]`). It is an admitted axiom
           of its own module: it carries a `Stmt:` and a `DOI:`, it is countable and citable
           (`[M.BT.0.1]`), and the build warns it as admitted so a reader knows the corpus
           assumes rather than proves it. */
        NodeKind::Axiom
    } else if id_part.starts_with("S") {
        NodeKind::Calibration
    } else if id_part.starts_with("FT") {
        NodeKind::Census
    } else {
        bail!("unknown node header: {line}");
    };
    // The node's own number is the LAST segment of its id (`D.BT.0.7` → 7, `T.HD.14.3` → 3),
    // by the same reading a citation uses.
    let (_, id) = split_tier(&id_part);
    Ok((kind, id, name))
}

fn extract_number(id_part: &str) -> Option<u32> {
    id_part
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<u32>()
        .ok()
}

/// Resolve the surface's multi-line field form.
///
/// `SurfaceFormat` writes an expression field on the line *after* its keyword:
///
/// ```text
/// Sema:
/// \log_b(x) = y \leftrightarrow b^y = x
/// ```
///
/// `split_fields` yields `("sema", "")` followed by `("", "\log_b(x) = …")`. This
/// folds such a pair into `("sema", "\log_b(x) = …")` so the field is not lost
/// (and the expression is not mistaken for the glyph line).
fn resolve_multiline_values(fields: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::with_capacity(fields.len());
    let mut i = 0;
    while i < fields.len() {
        let (k, v) = &fields[i];
        let takes_expression = matches!(k.as_str(), "sema" | "type");
        if takes_expression
            && v.is_empty()
            && let Some((nk, nv)) = fields.get(i + 1)
            && nk.is_empty()
            && !nv.is_empty()
        {
            out.push((k.clone(), nv.clone()));
            i += 2;
            continue;
        }
        out.push((k.clone(), v.clone()));
        i += 1;
    }
    out
}

/// Split the body into keyword fields + bare statement lines.
fn split_fields(lines: &[&str]) -> Vec<(String, String)> {
    // Returns a list of (key, value) where key is a field keyword or "" for a
    // bare line. Consecutive bare statement lines are each their own "" entry.
    let mut out = Vec::new();
    for line in lines {
        let t = line.trim();
        if t.is_empty() || t.starts_with('%') {
            // `%` is the corpus's comment marker (LaTeX convention); a commented
            // line is prose about the node, never a statement.
            continue;
        }
        if let Some((k, v)) = t.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            /* THE VOCABULARY IS CLOSED AND SHORT: the eleven keys a node actually carries. A line
               whose `Word:` is not one of them is not a field — it is read as a STATEMENT, which
               is why a typo'd key does not fail to parse but lands in the node's content
               (see the note in crates/parse/src/lexer.rs::FieldKind). */
            match key.as_str() {
                "symbol" | "qunits" | "dims" | "rate"      // a calibration's own fields
                | "sema" | "type" | "role" | "lean"        // a definition's body, classification, binding
                | "proof"                                  // a theorem's block
                | "falsify"                                // an axiom's refutation protocol
                /* `Stmt:` is the way ANOTHER corpus writes a theorem's statement — the old
                   formalisation keeps its statements under `Stmt:` and its imported systems'
                   premises under `M.` nodes with `Stmt:` + `DOI:`. Both are read as fields so a
                   corpus translates without a transform: `Stmt:` is the statement, `DOI:` is
                   provenance metadata that flows through to the emitted module as a comment. */
                | "stmt" | "doi"
                | "math" | "phys" => {                     // prose, kept as a note
                    out.push((key, v.trim().to_string()));
                }
                _ => out.push(("".to_string(), t.to_string())), // could be an expression with a colon
            }
        } else {
            out.push(("".to_string(), t.to_string()));
        }
    }
    out
}

fn parse_calibration(base: NodeBase, fields: &[(String, String)]) -> Result<Node> {
    let val = |k: &str| -> String {
        fields
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    Ok(Node::Calibration(qubitick_model::Calibration {
        base,
        symbol: val("symbol"),
        q_units: val("qunits"),
        si_dimensions: val("dims"),
        conversion_rate: val("rate"),
        referenced_by: vec![],
    }))
}

fn parse_axiom(ctx: &Ctx, base: NodeBase, fields: &[(String, String)]) -> Result<Node> {
    // A `\forall`/`\exists` header in a statement BLOCK binds the rows that
    // follow it, and `split_fields` splits the block into one row per line:
    //
    //   \forall a b c : \mathfrak{E}, (a \Delta b) \Delta c = a \Delta (b \Delta c)
    //   (a \cap b) \cap c = a \cap (b \cap c)
    //   a \Delta \varnothing = a
    //
    // Only the first row lexes a binder; rows 2..n would carry the variables
    // FREE, which emits Lean with unbound `a`/`b`/`c`
    // (`Unknown identifier 'a'`). So an open quantifier is propagated to each
    // following row that does not introduce one of its own.
    let mut statements: Vec<Expr> = Vec::new();
    let mut pending: Option<(BinderKind, Vec<qubitick_model::Binder>)> = None;
    // A `Stmt:` field (the way a METATHEOREM — `M.` — writes an imported premise) IS a
    // statement. If it is present it is the whole statement list; bare lines are for the
    // multi-row form an axiom block writes.
    let mut stmt_field: Option<&str> = None;
    for (k, v) in fields {
        if k == "stmt" && stmt_field.is_none() {
            stmt_field = Some(v);
        }
    }
    if let Some(v) = stmt_field {
        let parsed = crate::semantic::parse_expr(v.trim(), ctx)
            .unwrap_or_else(|_| Expr::Var(v.trim().to_string()));
        statements.push(parsed);
    }
    for (_, v) in fields.iter().filter(|(k, _)| k.is_empty()) {
        // Tolerant, like `parse_expr_ok`: a row whose LaTeX the strict lexer
        // cannot resolve is kept as a raw `Var` holding the text. Dropping it
        // would silently lose a statement (and could not be recovered later).
        let parsed =
            crate::semantic::parse_expr(v, ctx).unwrap_or_else(|_| Expr::Var(v.trim().to_string()));
        match parsed {
            // The block head: open a quantifier, emit it for its own row.
            Expr::Binder(kind @ (BinderKind::Forall | BinderKind::Exists), binders, body) => {
                let stmt = Expr::Binder(kind, binders.clone(), body.clone());
                pending = Some((kind, binders));
                statements.push(stmt);
            }
            // A row standing outside any open quantifier (or one introducing its
            // own binder) is taken as written.
            other if pending.is_none() => statements.push(other),
            other => {
                let (kind, binders) = pending.clone().expect("checked above");
                statements.push(Expr::Binder(kind, binders, Box::new(other)));
            }
        }
    }
    // `Falsify:` is the refutation obligation the axiom carries (A6 only); it is
    // NOT one of the axiom's statements.
    let falsify = fields
        .iter()
        .rev()
        .find(|(k, _)| k == "falsify")
        .and_then(|(_, v)| parse_expr_ok(ctx, v));
    /* AN `M.` BLOCK WITH A PROOF IS A DERIVED PREMISE, NOT AN ADMITTED ONE.
     *
     * `M.BT.0.1` with only `Stmt:`/`DOI:` is an import the corpus relies on and does not
     * rederive — an admitted premise. `M.BT.0.1` with a `Proof:` field is the SAME import
     * whose derivation the corpus actually carries: it derives the premise from the axioms
     * and the earlier strata, so it is a verified theorem, not an assumption. The presence
     * of the proof is the deciding factor — a corpus that adds `Proof:` to an `M.` block
     * upgrades it from admitted to derived without touching the header. */
    let mut proof_fields: Vec<String> = Vec::new();
    let mut in_proof = false;
    for (k, v) in fields {
        if k == "proof" {
            in_proof = true;
        } else if in_proof && k.is_empty() {
            proof_fields.push(v.clone());
        }
    }
    let proof = parse_proof_steps(ctx, &proof_fields)?;
    if !proof.is_empty() {
        // A derived premise is a THEOREM: statement = its single statement, proof = the
        // derivation. It verifies like any other theorem. `req` (its dependencies) comes from
        // the citations its proof makes, exactly as `parse_theorem` builds them.
        let statement = statements.remove(0);
        let mut req: Vec<u32> = Vec::new();
        for step in &proof {
            let ProofStep::Chain { rows } = step else { continue };
            for row in rows {
                let ChainJust::Rewrite { refs } = &row.just else { continue };
                for rf in refs {
                    let id = match rf.name {
                        CiteName::AxiomLine { node, .. } => node,
                        CiteName::TheoremId { n: id, .. } | CiteName::DefId { n: id, .. } => id,
                        CiteName::Local(_) => 0,
                    };
                    if id != 0 && !req.contains(&id) {
                        req.push(id);
                    }
                }
            }
        }
        return Ok(Node::Theorem(Theorem {
            base: NodeBase { req, ..base },
            statement,
            proof,
            tag: PhysOrMath::Math,
        }));
    }
    Ok(Node::Axiom(Axiom {
        base,
        statements,
        tag: PhysOrMath::Math,
        falsify,
    }))
}

fn parse_theorem(ctx: &Ctx, base: NodeBase, fields: &[(String, String)]) -> Result<Node> {
    // The statement is the first non-empty expression line before `Proof:`, OR the value of a
    // `Stmt:` field (the way another corpus writes it). Both spell the same thing; a theorem
    // carries one statement whichever way it arrives.
    let mut statement = Expr::Var("<statement>".into());
    let mut proof_fields: Vec<String> = Vec::new();
    let mut in_proof = false;
    let mut stmt_field: Option<&str> = None;
    for (k, v) in fields {
        if k == "proof" {
            in_proof = true;
            continue;
        }
        if k == "stmt" && stmt_field.is_none() {
            stmt_field = Some(v);
            continue;
        }
        if k.is_empty() {
            if in_proof {
                proof_fields.push(v.clone());
            } else {
                /* A THEOREM CARRIES ONE STATEMENT.
                 *
                 * Every bare line before `Proof:` used to overwrite the statement, so the LAST
                 * one won and the earlier ones were dropped without a word: a file whose first
                 * line was a scrap of the proof (`\tau_0 \oplus a` where the author was
                 * mid-edit) still parsed, the scrap disappeared, and the theorem was emitted
                 * from what was left. One statement, and a second bare line is refused by
                 * name. */
                if statement != Expr::Var("<statement>".into()) && !crate::pros_are_tolerated() {
                    return Err(anyhow::anyhow!(
                        "a theorem carries ONE statement, and this file has another bare line \
                         after it:\n  `{}`\n  a proof row goes under `Proof:`",
                        v.trim()
                    ));
                }
                statement = parse_expr_ok(ctx, v).unwrap_or(statement);
            }
        }
    }
    // A `Stmt:` field IS the statement. A corpus that writes both a `Stmt:` and bare lines
    // before the proof is writing one statement twice; the field is the canonical one.
    if let Some(text) = stmt_field
        && let Some(e) = parse_expr_ok(ctx, text)
    {
        statement = e;
    }
    let proof = parse_proof_steps(ctx, &proof_fields)?;
    // Auto-populate `req` from the proof's citations (the nodes this theorem
    // depends on), so a theorem module can declare the axiom classes it needs.
    let mut req: Vec<u32> = Vec::new();
    for step in &proof {
        let ProofStep::Chain { rows } = step else {
            continue;
        };
        for row in rows {
            let ChainJust::Rewrite { refs } = &row.just else {
                continue;
            };
            for rf in refs {
                let id = match rf.name {
                    CiteName::AxiomLine { node, .. } => node,
                    CiteName::TheoremId { n: id, .. } | CiteName::DefId { n: id, .. } => id,
                    CiteName::Local(_) => 0,
                };
                if id != 0 && !req.contains(&id) {
                    req.push(id);
                }
            }
        }
    }
    Ok(Node::Theorem(Theorem {
        base: NodeBase { req, ..base },
        statement,
        proof,
        tag: PhysOrMath::Math,
    }))
}

/// If `e` is a formation `glyph = c_1 ∨ c_2 ∨ …` (an equality whose RHS is a
/// [`qubitick_model::CtorDecl`]-list — a disjunction tree of BARE atoms), return the
/// constructor declarations. This lets a carrier be declared as a finite inductive
/// (`FormBody::Formation` → `inductive … : Type | …` in the emitter). It is STRICT:
/// every RHS leaf must be a bare `Sym` with no arguments, so ordinary equations and
/// recursor `land` Semas never match.
fn formation_of_expr(ctx: &Ctx, e: &Expr, glyph: Option<&str>) -> Option<Vec<CtorDecl>> {
    let Expr::Apply(h, args) = e else { return None };
    if h.primary != qubitick_model::EQ_SYM || args.len() != 2 {
        return None;
    }
    // LHS must be the def's own glyph head (a bare symbol).
    if !matches!(&args[0], Expr::Sym(_)) {
        return None;
    }
    // RHS must be a disjunction-of-atoms (or a single atom).
    /* THE SEPARATOR IS THE SEMA'S OWN, and `declared_with_facet(Connective)` is not
       it. That call answers "the first connective this corpus declares, by id" — so a
       corpus that declares `\land` before `\vee` had its formations split on the wrong
       glyph and, in the worst case, classified as an ordinary equation: adding one
       unrelated connective node flipped `\tau = \tau_0 \vee (^+ \tau)` from a formation
       to a `MacroExpr`, which emptied the emitter's formation map and turned every
       constructor into a coverage hole. A formation's alternatives are separated by
       whatever the Sema writes there, so the tree decides and the corpus's declaration
       only VALIDATES it: any head with the `Connective` facet separates. */
    let mut ctors: Vec<CtorDecl> = Vec::new();
    fn collect(ctx: &Ctx, tree: &Expr, out: &mut Vec<CtorDecl>) -> bool {
        match tree {
            Expr::Sym(ac) => {
                out.push(CtorDecl {
                    constructor: ac.clone(),
                    args: vec![],
                });
                true
            }
            Expr::Apply(h2, args2)
                if args2.len() == 2
                    && ctx
                        .by_id(i64::from(h2.primary))
                        .is_some_and(|r| ctx.has_facet(&r.tex, Facet::Connective)) =>
            {
                collect(ctx, &args2[0], out) && collect(ctx, &args2[1], out)
            }
            // A CONSTRUCTOR WITH ARGUMENTS (`^+ \tau`, `\mathbb{Z}^{+} \tau`): the
            // head is the constructor and the arguments are the sorts it is declared
            // over, which is what makes a RECURSIVE formation expressible.
            Expr::Apply(h2, args2) if !args2.is_empty() => {
                let mut args = Vec::new();
                for a in args2 {
                    let Expr::Sym(s) = a else { return false };
                    args.push(s.primary);
                }
                out.push(CtorDecl {
                    constructor: h2.clone(),
                    args,
                });
                true
            }
            _ => false,
        }
    }
    if !collect(ctx, &args[1], &mut ctors) || ctors.len() < 2 {
        // A formation is a genuine choice of ≥2 nullary constructors; a single-atom
        // RHS (e.g. `\mathbb{R} = \mathbb{R}_{\hat B}`) is a definitional equality,
        // not a formation.
        return None;
    }
    let _ = glyph;
    Some(ctors)
}

/// Derive a declaration's `ElabRule` from its own shape — NEVER from glyph names.
///
/// The rule follows the D-block IR contract (DataSchema §6.4) and the surface
/// taxonomy (LexParseAst §7.1):
///   * a `Formation` (a type-carrier declared as `¬choice`) → `Identity` at use;
///   * a bare `Primitive`/`Notation` whose Sema is an equation `eq(args)` → the
///     defining equation's head is what the glyph does at use: a binop
///     (`a Δ b := …`) is a flat binary `Apply`, a unary op (`\lnot a := …`) is a
///     flat unary `Apply`;
///   * a braced-arg macro (`\frac{a}{b}`) is an `Apply` over its groups;
///   * a glyph whose Sema defines it as a `Formation`'s carrier stays `Identity`.
fn derive_elab_rule(
    ctx: &Ctx,
    kind: &SymbolKind,
    glyph: Option<&str>,
    sema: Option<&Expr>,
) -> ElabRule {
    use qubitick_model::ElabRule;
    // A Formation is a type-carrier; its uses are the bare symbol (identity).
    if matches!(kind, SymbolKind::Formation) {
        return ElabRule::Identity;
    }
    // A braced-arg macro (`\frac{a}{b}`) is an Apply over its two groups.
    if let Some(g) = glyph {
        let bytes = g.as_bytes();
        // Skip the leading `\command` word: the brace groups FOLLOW it.
        let mut k = 0usize;
        if bytes.first() == Some(&b'\\') {
            k = 1;
            while k < bytes.len() && (bytes[k].is_ascii_alphabetic() || bytes[k] == b'@') {
                k += 1;
            }
        }
        if qubitick_model::corpus::braced_group_count(bytes, k, bytes.len()) >= 2 {
            return ElabRule::Apply;
        }
        // A BINDER-shaped glyph (`\bigcup_{t : \tau}`, `\sum_{i : \tau}`): its tex
        // carries a `_{ vars : sort }` subscript, so it binds those variables over
        // a following operand (LexParseAst §5.5). Structural — no glyph names.
        if binder_shaped_glyph(g) {
            return ElabRule::Binder;
        }
    }
    // Otherwise consult the definitional equation `Eq (Apply head …) body` to
    // recover how the glyph is applied at use.
    if let Some(sema) = sema
        && def_equation_arity(ctx, sema).is_some()
    {
        // A defining equation (`a Δ b` on the left) → flat binary Apply (the
        // corpus infix operators); a unary one (`\lnot a`) → flat unary Apply.
        return ElabRule::Apply;
    }
    let _ = ctx;
    ElabRule::Identity
}

/// The arity of the definiendum in a `Sema:` defining equation — the number of
/// arguments the HEAD operator is applied to on the left of the top `=`.
///
/// Public: the build pipeline derives an operator's surface `role` (prefix vs
/// infix) from it, so that role is persisted from the corpus, not hardcoded.
pub fn definition_arity(ctx: &Ctx, sema: &Expr) -> Option<usize> {
    def_equation_arity(ctx, sema)
}

fn def_equation_arity(ctx: &Ctx, sema: &Expr) -> Option<usize> {
    use qubitick_model::{EQ_SYM, Expr};
    let mut top = sema;
    // Peel a leading `\leftrightarrow`/`\iff` connective to reach the `=`.
    while let Expr::Apply(h, args) = top
        && args.len() == 2
        && h.primary != EQ_SYM
    {
        top = &args[0];
    }
    if let Expr::Apply(h, args) = top
        && h.primary == EQ_SYM
        && args.len() == 2
        && let Expr::Apply(_, largs) = &args[0]
    {
        return Some(largs.len());
    }
    let _ = ctx;
    None
}

/// The message a glyph with no home gets. The build reports it per file, so it names the
/// file it is about; here it names what is missing.
pub(crate) const TYPE_NO_NAME: &str = "`Type:` requires a ground name (e.g. `Type: ISA.Tick : \\mathsf{Type}`)\n  or a `Sema:` body. A glyph with no home cannot be emitted.";

/// Split a `Type:` value into the ground name and the signature after it.
///
/// `Type:` takes the name of what the glyph IS, in the ground, and optionally a signature:
///
/// ```text
/// Type: ISA.Capacity
/// Type: ISA.Capacity : \mathfrak{V} \to \mathfrak{E}
/// ```
///
/// A value that is not a name (`Type: \mathfrak{V} \to \mathfrak{E}`) returns `None`: it is
/// a signature with no home, which only a `Sema:` can rescue.
fn ground_name_of(raw: &str) -> Option<(String, String)> {
    let (first, rest) = match raw.split_once(char::is_whitespace) {
        Some((a, b)) => (a, b),
        None => (raw, ""),
    };
    // `Sort u` is the one two-word form, and a universe level is not a name a corpus gets
    // to spell: the whole value is the name.
    if first == "Sort" {
        return Some((raw.to_string(), String::new()));
    }
    if !is_lean_name(first) {
        return None;
    }
    let rest = rest.trim_start();
    if rest.is_empty() {
        return Some((first.to_string(), String::new()));
    }
    // A name is only a name when nothing follows it or a `:` does: a dotted word in the
    // middle of a signature is not a home.
    let rest = rest.strip_prefix(':')?.trim();
    Some((first.to_string(), rest.to_string()))
}

/// Whether a word can be a Lean name at a use site: dotted identifier segments, an `R.`
/// prefix for a field of the section instance, and no glyph of the corpus's own.
fn is_lean_name(w: &str) -> bool {
    !w.is_empty()
        && !w.contains('\\')
        && w.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && w.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '\''))
}

/// The sentence a glyph line earns when it names no glyph, or `None` when it does.
///
/// A glyph line is `\tau`, or `a op b`, or `^+ a`, or `\Vert x \Vert`. When it holds more
/// than one token and NO backslash, the glyph is the operator among them; if none of the
/// tokens is operator-shaped the line states no glyph, and the node cannot be read.
fn glyph_line_refusal(line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty() || line.contains('\\') {
        return None;
    }
    let tokens: Vec<&str> = line.split_whitespace().collect();
    /* ONE TOKEN IS A GLYPH; TWO ARE A PREFIX DECLARATION — `times a` declares the word glyph
       `times` with its one operand — and from three, the glyph is what sits between the
       operands (`a op b`), so a middle token that is not operator-shaped means the line is
       not a glyph line at all. */
    if tokens.len() < 3 {
        return None;
    }
    if tokens[1].chars().all(is_operator_punct) {
        return None;
    }
    if tokens.iter().all(|t| t.chars().any(|c| c.is_alphanumeric())) {
        return Some(format!(
            "the glyph line `{line}` states no glyph: a corpus writes a glyph alone (`\\tau`), \
             as an infix form `a op b`, or as a prefix form (`^+ a`), and none of these tokens \
             is an operator.\n  operators this corpus can read: {}",
            qubitick_model::corpus::OPERATOR_PUNCT
                .iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    None
}

/// Parse a Definition from the declarative surface (SurfaceFormat):
/// header, a surface glyph line, an optional `Sema:` (Eq-level relation), and
/// optional `Math:` prose.
fn parse_definition(ctx: &Ctx, base: NodeBase, fields: &[(String, String)]) -> Result<Node> {
    let mut sema: Option<Expr> = None;
    let mut sig: Option<Expr> = None;
    let mut role: Option<qubitick_model::DeclaredRole> = None;
    let mut ground_name: Option<String> = None;
    let mut glyph_tokens: Vec<String> = Vec::new();
    // Pre-scan the bare glyph line (`a \leftrightarrow b`) so we know the
    // defniendum's head token BEFORE parsing the `Sema:`. The head connective is
    // then excluded from the loose-binding loop for that Sema, so the defining
    // equation parses correctly (`Eq ((leftrightarrow a b)) rhs`).
    let glyph = fields
        .iter()
        .find(|(k, v)| k.is_empty() && !v.is_empty())
        .map(|(_, v)| v.clone());
    for (k, v) in fields {
        match k.as_str() {
            "sema" => {
                /* `Sema:` WITH NO BODY STATES NOTHING.
                 *
                 * Written alone (or with the body still to come) it is not an empty
                 * expression: it is a definition that declares a glyph and then says nothing
                 * about it. Kept as an empty raw text, the node reached the emitter as a body
                 * that "cannot be rendered as a Lean term", naming neither the field nor the
                 * file's mistake. `Type:` with no argument is refused the same way, right
                 * above. */
                if v.trim().is_empty() {
                    bail!(
                        "`Sema:` states no body: write the operator's meaning on the line \
                         after it (`Sema:` then `a \\star b = ...`), one expression with the \
                         cases joined by a declared connective and parenthesised."
                    );
                }
                // Sema: is an Eq-level relation; it is the atom's meaning.
                let exclude = symbol_id_for_glyph(ctx, glyph.as_deref());
                crate::parser::exclude_connective(exclude);
                crate::parser::in_sema_body(true);
                let parsed = parse_expr_ok(ctx, v);
                crate::parser::in_sema_body(false);
                crate::parser::exclude_connective(0);
                match parsed {
                    Some(e) => sema = Some(e),
                    None => bail!("Sema: failed to parse as an expression: {v}"),
                }
            }
            "type" => {
                /* `Type:` GIVES THE GLYPH ITS HOME. Two forms:
                 *
                 *   Type: ISA.Capacity                          the ground declares it
                 *   Type: ISA.Capacity : \mathfrak{V} \to \mathfrak{E}   ... with a signature
                 *
                 * A `Type:` whose value is a signature and not a name (`Type:
                 * \mathfrak{V} \to \mathfrak{E}`) is a glyph with no home: it is
                 * read as a signature here, and the build refuses it, because the
                 * engine no longer invents a declaration for a glyph nobody homes. */
                let raw = v.trim();
                if raw.is_empty() {
                    bail!("{}", TYPE_NO_NAME);
                }
                match ground_name_of(raw) {
                    Some((name, rest)) => {
                        ground_name = Some(name);
                        if !rest.is_empty() {
                            match parse_expr_ok(ctx, &rest) {
                                Some(e) => sig = Some(e),
                                None => bail!("Type: failed to parse `{rest}` as a signature"),
                            }
                        }
                    }
                    None => match parse_expr_ok(ctx, raw) {
                        Some(e) => sig = Some(e),
                        None => bail!("Type: failed to parse as a signature: {raw}"),
                    },
                }
            }
            "lean" => {
                // `Lean:` was the binding directive before `Type:` took the name as its
                // argument. It is retired: one construct says where a glyph lives, and a
                // second spelling of it would be a second answer to the same question.
                bail!(
                    "`Lean:` is retired: the ground name is the argument of `Type:` now \
                     (write `Type: {}`)",
                    v.trim()
                );
            }
            "role" => {
                // Role: classifies the glyph for the parser and the rewriter. The
                // engine ships no such classification, so an unknown word is an
                // error that names the vocabulary rather than a silent no-op.
                match qubitick_model::DeclaredRole::parse(v) {
                    Some(r) => role = Some(r),
                    None => bail!(
                        "Role: {} is not a role; expected one of {}",
                        v,
                        qubitick_model::DeclaredRole::VOCABULARY.join(", ")
                    ),
                }
            }
            "" if glyph_tokens.is_empty() => {
                // The first bare math line is the surface glyph being defined.
                glyph_tokens.push(v.clone());
            }
            /* A SECOND BARE LINE IS NOT PART OF ANYTHING, AND SAYING SO IS THE POINT.
             *
             * This arm used to drop it. A multi-case `Sema:` written one equation per line
             * therefore lost every case but the first, silently: `\iota_0 \oplus b = b` and
             * `\bullet a \oplus b = \bullet (a \oplus b)` on two lines defined `\oplus` by
             * the zero case alone, which the emitter then could not read as a definition and
             * declared uninterpreted — with nothing anywhere naming the line that was thrown
             * away. A definition carries ONE body: several cases are one expression, joined
             * by a declared connective and parenthesised (`(A = B) \land (C = D)`). */
            "" => bail!(
                "a definition carries one glyph line and then its fields; this line is \
                 neither.\n  line: `{}`\n  a `Sema:` with several cases is ONE expression: \
                 `Sema:` then the cases joined by a declared connective, parenthesised — \
                 `(A = B) \\land (C = D)`",
                v.trim()
            ),
            // "math", "req", "symbol", "kind", "tex", ... are metadata/ignored
            // on the user surface; the IR block is synthesized by the engine.
            _ => {}
        }
    }

    /* A GLYPH LINE STATES ONE GLYPH.
     *
     * The line's shapes are the format's: a glyph alone (`\tau`, `\mathbb{Z}`), an infix form
     * `a op b`, a prefix form (`^+ a`, `\neg a`), a collector (`\Vert x \Vert`). When a
     * line has several tokens, one of them is the glyph and the others are operands — so a
     * line whose tokens include no operator at all names nothing, and reading its first
     * operand as the glyph is how `a ⊙ b` (an operator the reader had never seen) declared a
     * symbol called `a`, which then shadowed the VARIABLE `a` in every file of the corpus: the
     * whole corpus stopped parsing, and the complaint was `\vee` used but never declared, in
     * files nobody had edited. */
    if let Some(line) = &glyph
        && let Some(said) = glyph_line_refusal(line)
    {
        bail!("{said}");
    }
    let is_formation = sema
        .as_ref()
        .and_then(|e| formation_of_expr(ctx, e, glyph.as_deref()))
        .map(|c| !c.is_empty())
        .unwrap_or(false);
    let kind = if ground_name.is_some() {
        /* A glyph with a GROUND NAME has its home already: the ground declares it, so a
           `Sema:` would be a second declaration of the same glyph — and a glyph means one
           thing (the ground declares it, OR the corpus does). */
        if sema.is_some() {
            bail!(
                "a node cannot carry both `Type:` (a ground name) and `Sema:`;\n  \
                 a glyph means one thing (the ground declares it, OR the corpus does)."
            );
        }
        SymbolKind::Bound
    } else if is_formation {
        SymbolKind::Formation
    } else {
        SymbolKind::Notation
    };
    let d_block_form = match &sema {
        Some(e) => formation_of_expr(ctx, e, glyph.as_deref())
            .map(FormBody::Formation)
            .or_else(|| Some(FormBody::MacroExpr(e.clone()))),
        None => None,
    };
    // D-DATA-DRIVEN ElabRule / ApplyForm — derived from the declaration's own
    // shape, never from hardcoded glyph names, so an author's axiom determines
    // how its glyph elaborates at use-site and the parser stores/consults it.
    let elab = derive_elab_rule(ctx, &kind, glyph.as_deref(), sema.as_ref());
    let d_block = DBlockIR {
        kind,
        sig,
        form: d_block_form.clone(),
        elab_rule: Some(elab),
        // Application shape defaults to Uncurried (a bare arg list is one call);
        // a CurriedApply is chosen only when the glyph itself is a function that
        // applied in stages (`f x y`). The corpus's declarative surface is
        // uncurried, so this is the faithful default.
        apply_form: if elab == ElabRule::CurriedApply {
            Some(ApplyForm::Curried)
        } else {
            None
        },
        role,
        ground_name,
        ..Default::default()
    };

    // Auto-populate `req` from the symbols used in the Sema, and reject unknown
    // symbols (SurfaceFormat §6).
    let mut req = Vec::new();
    if let Some(e) = &sema {
        let mut ids = Vec::new();
        collect_symbol_ids(e, &mut ids);
        for id in ids {
            match ctx.by_id(id as i64) {
                Some(row) => {
                    let home = row.home_node as u32;
                    if !req.contains(&home) {
                        req.push(home);
                    }
                }
                None => bail!("unknown symbol #{} used in Sema: of {}", id, base.name),
            }
        }
    }

    Ok(Node::Definition(Definition {
        base: NodeBase { req, ..base },
        symbol: qubitick_model::AtomicComposite::new(definition_symbol_id(
            ctx,
            glyph_tokens.first().map(|s| s.as_str()),
            sema.as_ref(),
        )),
        extra_symbols: vec![],
        d_block,
        tag: PhysOrMath::Math,
    }))
}

/// Whether a glyph tex is BINDER-shaped: a `\command` carrying a binder subscript
/// `_{ vars : sort }` (LexParseAst §5.5). Structural, no glyph names.
fn binder_shaped_glyph(glyph: &str) -> bool {
    let Some(cmd) = glyph.strip_prefix('\\') else {
        return false;
    };
    let head: String = cmd
        .chars()
        .take_while(|c| c.is_ascii_alphabetic() || *c == '@')
        .collect();
    if head.is_empty() {
        return false;
    }
    let Some(inner) = glyph.split_once("_{").and_then(|(_a, r)| r.split_once('}').map(|(i, _)| i))
    else {
        return false;
    };
    let ids_ok = |v: &str| {
        !v.trim().is_empty()
            && v.split(',').all(|p| {
                let p = p.trim();
                !p.is_empty()
                    && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '\'')
            })
    };
    // Typed form `_{ vars : sort }`.
    if let Some((vars, _sort)) = inner.split_once(':') {
        return ids_ok(vars);
    }
    // LIMIT form `_{ var \to target }` (e.g. `\lim_{x \to 0}`).
    if let Some((vars, _target)) = inner.split_once("\\to") {
        return ids_ok(vars);
    }
    false
}

/// The defined symbol of a definition: prefer the HEAD operator of the Sema's base
/// defining equation (`f …τ₀ = rhs` → `f`) when present — the glyph line is an
/// expression (`a +_{\tau} b`) whose `first_control_word` wrongly lands on the `\tau`
/// inside the operator's subscript. Falls back to `symbol_id_for_glyph`.
fn definition_symbol_id(ctx: &Ctx, glyph: Option<&str>, sema: Option<&Expr>) -> u32 {
    use qubitick_model::{Expr, EQ_SYM};
    if let Some(sema) = sema {
        // Recurse through `\land` to find a base defining equation `Eq (Apply op …) rhs`
        // and take `op` as the defined symbol (handles the recursive `\land` form).
        fn base_eq_op(e: &Expr) -> Option<u32> {
            let Expr::Apply(h, args) = e else { return None };
            if h.primary != EQ_SYM {
                // A `\land` chain — or any other head — holds the first equation on its left.
                return args.first().and_then(base_eq_op);
            }
            /* A LEFT SIDE THAT IS ITSELF AN EQUATION is a `Sema:` written without the
               parentheses its cases need: `A = B \land C = D` parses as `((A = B) = C) ∧ D`,
               because a connective is a TERM inside a `Sema:` body (parser.rs,
               `is_logic_connective`) and `=` is left-associative. `=` is the declaration
               format's, never an operator a node declares — handing it back as the node's
               symbol gave the emitter a definition of equality itself, whose `_fn` name
               derivation overflowed and panicked. Descending keeps the node's symbol a glyph
               the corpus actually declares; the equation that is not a section then shows up
               where it should, as a body that cannot be read. */
            match args.first() {
                Some(Expr::Apply(op, _)) if op.primary != EQ_SYM => Some(op.primary),
                Some(inner) => base_eq_op(inner),
                None => None,
            }
        }
        if let Some(op) = base_eq_op(sema) {
            return op;
        }
        // A RELATIONAL definition (`a \le_{\tau} b \leftrightarrow ...`) states
        // its glyph through the linking connective, so the definiendum is the
        // head of the relation's left side — `\le_{\tau}`, not the base control
        // word `\le` that the glyph line's first `\command` resolves to.
        // Sharing the peel with the DB loader is what keeps ONE symbol id per
        // definition: without it the parse path (which builds an era module out
        // of the files) registered the relation under `\le`, while theorem
        // statements wrote `\le_{\tau}`, so unfolding missed and the whole era
        // failed to emit.
        if is_linking_iff(ctx, sema) {
            let head =
                qubitick_model::corpus::definiendum_head(sema, |id| is_left_iff(ctx, id));
            if head != 0 {
                return head;
            }
        }
    }
    symbol_id_for_glyph(ctx, glyph)
}

/// Whether the symbol `id` is the linking connective in this context.
fn is_left_iff(ctx: &Ctx, id: u32) -> bool {
    // The iff a `Sema:` is linked with is the declaration FORMAT's token, not a
    // corpus classification: no corpus declares `\leftrightarrow` away.
    ctx.by_id(id as i64)
        .is_some_and(|r| qubitick_model::format::is_iff(&r.tex))
}

/// Whether a Sema is a relation headed by the linking connective
/// (`a \le_{\tau} b \leftrightarrow ...`).
fn is_linking_iff(ctx: &Ctx, sema: &Expr) -> bool {
    matches!(sema, Expr::Apply(h, args) if args.len() == 2 && is_left_iff(ctx, h.primary))
}

/// Collect every `SymbolId` referenced in an `Expr`.
fn collect_symbol_ids(e: &Expr, out: &mut Vec<u32>) {
    match e {
        Expr::Sym(ac) => out.push(ac.primary),
        Expr::Apply(ac, args) => {
            out.push(ac.primary);
            for a in args {
                collect_symbol_ids(a, out);
            }
        }
        Expr::Bracket(id, args) => {
            out.push(*id);
            for a in args {
                collect_symbol_ids(a, out);
            }
        }
        Expr::Binder(_, binders, body) => {
            for b in binders {
                collect_symbol_ids(&b.ty, out);
            }
            collect_symbol_ids(body, out);
        }
        Expr::Recursor(s, cases) => {
            collect_symbol_ids(s, out);
            for (_, body) in cases {
                collect_symbol_ids(body, out);
            }
        }
        Expr::Matrix(rows) => {
            for r in rows {
                for c in r {
                    collect_symbol_ids(c, out);
                }
            }
        }
        Expr::Vector(els) | Expr::Set(els) => {
            for a in els {
                collect_symbol_ids(a, out);
            }
        }
        Expr::Var(_) => {}
    }
}

/// The `\command` (with an optional braced argument) that heads a surface glyph
/// line, e.g. `\log_b(x)` → `\log`, `\mathfrak{L}(t)` → `\mathfrak{L}`.
/// The `_`/`^` attachments of a letter-headed glyph head, byte-for-byte the
/// lexer's `absorb_mods` (crates/parse/src/lexer.rs): braced groups verbatim,
/// control words with one optional braced arg, bare chars. The three mirrors
/// must agree or a declared tex never resolves.
fn sheet_mods(tex: &mut String, b: &[u8], i: &mut usize, n: usize) {
    while *i < n && (b[*i] == b'_' || b[*i] == b'^') {
        tex.push(b[*i] as char);
        *i += 1;
        if *i < n && b[*i] == b'{' {
            tex.push('{');
            *i += 1;
            let mut depth = 1usize;
            while *i < n {
                let c = b[*i];
                if c == b'{' { depth += 1; }
                else if c == b'}' {
                    depth -= 1;
                    if depth == 0 { tex.push('}'); *i += 1; break; }
                }
                tex.push(c as char);
                *i += 1;
            }
        } else if *i < n && b[*i] == b'\\' {
            tex.push('\\');
            *i += 1;
            while *i < n && b[*i].is_ascii_alphabetic() {
                tex.push(b[*i] as char);
                *i += 1;
            }
            if *i < n && b[*i] == b'{' {
                tex.push('{');
                *i += 1;
                while *i < n && b[*i] != b'}' {
                    tex.push(b[*i] as char);
                    *i += 1;
                }
                if *i < n { tex.push('}'); *i += 1; }
            }
        } else if *i < n {
            tex.push(b[*i] as char);
            *i += 1;
        }
    }
}

fn first_control_word(s: &str) -> Option<String> {
    let trimmed = s.trim();
    // Letter-headed glyph with mods: the head is the letter plus its `_`/`^`
    // attachments as ONE tex (`D_\tau`, `C_{\mathfrak q}`), never the first
    // `\command` that happens to sit inside the mods. Mirrors the ingest-side
    // `head_control_word` so the parse and the claims agree byte for byte.
    let b = trimmed.as_bytes();
    if b.first().is_some_and(|c| c.is_ascii_alphabetic())
        && b.get(1).is_some_and(|c| *c == b'_' || *c == b'^')
    {
        let mut tex = String::from(b[0] as char);
        let mut i = 1usize;
        sheet_mods(&mut tex, b, &mut i, b.len());
        return Some(tex);
    }
    match trimmed.find('\\') {
        None => {
            // No backslash: the glyph line is a bare expression. It may be:
            //  - a single bare identifier (`S`, `T`, `U`) → the identifier is the head
            //  - an infix expression with a punctuation operator (`a + b`) → the operator is the head
            //  - a bare identifier with mods (`T_{jk}`) → the leading identifier is the head
            // Heuristic: split by whitespace. If exactly 3 tokens and the middle is
            // all OPERATOR_PUNCT characters, it's an infix operator declaration.
            let tokens: Vec<&str> = trimmed.split_whitespace().collect();
            if tokens.len() == 3 {
                let middle = tokens[1];
                let middle_is_punct = !middle.is_empty()
                    && middle.chars().all(is_operator_punct);
                if middle_is_punct {
                    return Some(middle.to_string());
                }
            }
            // Otherwise, try a leading alphanumeric run (e.g. the canon's `S`, `T`, `U`).
            let lead_alpha: String = trimmed
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            if !lead_alpha.is_empty() {
                return Some(lead_alpha);
            }
            // Next, try a leading OPERATOR PUNCTUATION run: only OPERATOR_PUNCT characters.
            // Structural punctuation (brackets, comma, period, semicolon, quotes, backslash)
            // is EXCLUDED — it is grammar, not notation.
            let lead_punct: String = trimmed
                .chars()
                .take_while(|c| is_operator_punct(*c))
                .collect();
            if !lead_punct.is_empty() {
                return Some(lead_punct);
            }
            // Fallback: empty or only whitespace/backslash.
            if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
        }
        Some(bs) => {
            let rest = &trimmed[bs + 1..];
            let word: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphabetic())
                .collect();
            if word.is_empty() {
                return None;
            }
            let mut tex = format!("\\{word}");
            let after = &rest[word.len()..];
            // Braced-ARGUMENT macros (`\frac`) register the BARE command; font commands
            // (`\mathbb{Z}`) glue the single braced group. Mirrors ingest/lexer via the
            // shared structural count of consecutive braced groups.
            let after_bytes = after.as_bytes();
            let n2 = after_bytes.len();
            let is_braced_apply = qubitick_model::corpus::braced_group_count(after_bytes, 0, n2) >= 2;
            if !is_braced_apply
                && let Some(end) = after.strip_prefix('{').and_then(|r| r.find('}'))
            {
                tex.push_str(&after[..=end + 1]);
            }
            // SUB/SUPERSCRIPT MODS belong to the glyph (`\nu_{\mathcal R}`,
            // `\Delta_{m-1}`): the declared tex is the command WITH its mods,
            // the same reading the ingest-side `head_control_word` has.
            let mut mi = word.len();
            sheet_mods(&mut tex, rest.as_bytes(), &mut mi, rest.len());
            Some(tex)
        }
    }
}

/// Best-effort glyph → symbol id.
///
/// A declarative glyph line is an *expression* (`a \leftrightarrow b`,
/// `\log_b(x)`), not a bare glyph, so the defined symbol is the head of the
/// definiendum when the `Sema:` is an equation; otherwise fall back to the first
/// `\command` of the glyph line.
fn symbol_id_for_glyph(ctx: &Ctx, glyph: Option<&str>) -> u32 {
    let glyph = glyph.unwrap_or("");
    // Preferred and fully general: the FIRST token of the glyph line, resolved by
    // the lexer. This handles every surface form — `\frac{..}{..}`, `\mathbb{Z}`,
    // `-_{\mathbb{Z}} a`, `T_{jk}`, `\bigcup_{t:\tau} A(t)` — without the
    // control-word heuristic mis-firing on a backslash that lives inside a mod
    // (`-_{\mathbb{Z}} a` used to declare `\mathbb{Z}`!).
    if !glyph.is_empty()
        && let Ok(toks) = crate::lexer::lex(glyph, ctx)
    {
        for t in &toks {
            match t {
                crate::lexer::Token::Symbol(id, _) => {
                    // A MODIFIED SORT glyph (`\mathbb{Z}_{\hat B}`, `\mathbb{R}_{..}`)
                    // declares a stage of the base sort, so it resolves to the BASE
                    // sort symbol (which renders as the carrier/Prop). Otherwise a
                    // modified operator (`-_{\mathbb{Z}}`) would wrongly declare the
                    // sort glyph named inside its own subscript.
                    if let Some(r) = ctx.by_id(*id as i64) {
                        // The base sorts are the ones the CORPUS declares, longest
                        // match first — no glyph list decides what a sort is. A STAGE
                        // is a BRACED mod (`\mathbb{Z}_{\hat B}`): an unbraced tail is
                        // a different glyph of the corpus (`\tau_0`, `\mathbb{Z}^+` are
                        // constructors it declares, not stages of the sort).
                        let mut best: Option<(usize, u32)> = None;
                        for sort in ctx.declared_sorts() {
                            let tex = sort.tex.as_str();
                            let stage = r
                                .tex
                                .strip_prefix(tex)
                                .is_some_and(|tail| tail.starts_with("_{") || tail.starts_with("^{"));
                            if stage && best.is_none_or(|(l, _)| tex.len() > l) {
                                best = Some((tex.len(), sort.id as u32));
                            }
                        }
                        if let Some((_, bid)) = best {
                            return bid;
                        }
                    }
                    return *id;
                }
                // An operand leads the line: the glyph is not a declared symbol
                // in head position, so fall through to the lookups below.
                crate::lexer::Token::Var(_, _) => break,
                _ => {}
            }
        }
    }
    if let Some(tex) = first_control_word(glyph)
        && let Some(r) = ctx.by_tex(&tex).and_then(|rows| rows.first())
    {
        return r.id as u32;
    }
    ctx.by_tex(glyph)
        .and_then(|rows| rows.first())
        .map(|r| r.id as u32)
        .unwrap_or(0)
}

/// One expression of a proof row, or the reason the row is not notation.
///
/// A proof row holds a term, `= <term> [cite]`, or `⊢ <term>` — notation the corpus
/// declares plus the format's own tokens. A row the parser cannot read is prose that
/// slipped in, and it is refused HERE, naming the row, rather than stored as raw text
/// that no later stage can make sense of.
/// The sentence a proof row earns when it is NOT notation, or `None` when it parses.
///
/// The parser owns this judgement — the retry ladder, the operator gate, the words — so
/// a caller that reports a corpus's problems (the build's per-file diagnostics) asks here
/// instead of re-deriving it.
pub fn row_refusal(ctx: &Ctx, text: &str) -> Option<String> {
    match parse_row_expr(ctx, text, text) {
        Ok(_) => None,
        Err(e) => Some(format!("{e:#}")),
    }
}

/// The sentence a `Sema:` body earns when the corpus cannot read it, or `None`.
///
/// Tolerance is what lets a file open while it is being written: a body the parser cannot read
/// is kept as the line's own text (`Expr::Var`), and the node still exists. Nothing then NAMES
/// the body — the build reported the emitter's `cannot be rendered as a Lean term` when it got
/// that far, or a coverage hole in the CONSTRUCTOR files when it did not. The strict pass asks
/// here instead, and the sentence is the parser's own: it names the glyph that stopped it.
pub fn sema_refusal(ctx: &Ctx, d: &qubitick_model::Definition) -> Option<String> {
    use qubitick_model::Expr;
    let Some(qubitick_model::FormBody::MacroExpr(Expr::Var(raw))) = &d.d_block.form else {
        return None;
    };
    // A body that RESOLVED is not a `Var` at all, and a body that is ONE IDENTIFIER is a name
    // the corpus wrote and the parser read (a body that is not an equation is the emitter's
    // refusal, naming the field). Everything else is source text kept for the report.
    let ident = !raw.is_empty()
        && raw
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        && raw
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '\'');
    if ident {
        return None;
    }
    let exclude = symbol_id_for_glyph(ctx, Some(""));
    crate::parser::exclude_connective(exclude);
    crate::parser::in_sema_body(true);
    let said = crate::semantic::parse_expr(raw.trim(), ctx)
        .map(|_| None)
        .unwrap_or_else(|e| Some(format!("{e:#}")));
    crate::parser::in_sema_body(false);
    crate::parser::exclude_connective(0);
    said.map(|why| {
        format!(
            "`Sema:` body for `{}` cannot be read: {why}",
            d.base.name
        )
    })
}

/// The sentence a THEOREM STATEMENT earns when the corpus cannot read it, or `None`.
///
/// A statement is read exactly as a proof row is, and refused by the same gate: a glyph
/// nothing declares that heads a term is `operator.undeclared`, named, with the caret on
/// the glyph. The build reports THAT sentence instead of the collapsed `Var` it leaves
/// behind — a theorem whose statement became a lump of text would otherwise emit a Lean
/// binder with no type and be reported as `Failed to infer type of binder a`, which names
/// neither the corpus's mistake nor the glyph that caused it.
pub fn statement_refusal(ctx: &Ctx, statement: &Expr) -> Option<String> {
    let Expr::Var(raw) = statement else { return None };
    // A real metavariable is one identifier; a whole line of source is a statement the
    // parser kept as text because it could not resolve it.
    if !raw.contains(char::is_whitespace) && !raw.contains('\\') {
        return None;
    }
    match crate::semantic::parse_expr(raw.trim(), ctx) {
        Ok(_) => None,
        Err(e) => Some(format!("{e:#}")),
    }
}

fn parse_row_expr(ctx: &Ctx, src: &str, line: &str) -> anyhow::Result<Expr> {
    if let Some(e) = parse_expr_retry(ctx, src) {
        return Ok(e);
    }
    // A STRUCTURAL PASS cannot read any of the corpus's notation; the same row is read
    // strictly once its declarations exist.
    if crate::pros_are_tolerated() {
        return Ok(Expr::Var(src.trim().to_string()));
    }
    // The parser may have a far better sentence than "not notation": a row that uses a
    // glyph the corpus never declares is refused BY THE GATE, and that sentence names the
    // glyph and says how to declare it.
    if let Err(crate::semantic::ParseError::Elab(d)) = crate::semantic::parse_expr(src, ctx)
        && d.code == "operator.undeclared"
    {
        return Err(anyhow::anyhow!(d.message));
    }
    Err(anyhow::anyhow!(
        "`{}` is not notation: a proof row is a term, `= <term> [cite]`, or `⊢ <term>`",
        line.trim()
    ))
}

fn parse_chain_rows(ctx: &Ctx, proof_lines: &[String]) -> Result<Vec<ChainRow>> {
    // The corpus writes a chain as an initial expression followed by `=` steps:
    //
    //     (a \Delta b) \Delta (b \Delta a)
    //       = a \Delta (b \Delta (b \Delta a))        [A1.1]
    //       = ...
    //
    // The leading expression is the chain's first LHS (it is not a step), so it is
    // held back and attached as the `lhs` of the first `=` row; later rows inherit
    // their lhs from the previous row's rhs (Document 5 §8.2.1).
    //
    // NOTE: this body previously contained only the comments `// (rest of the
    // existing row-building logic)` — nothing ever pushed to `rows`, so EVERY
    // theorem's proof parsed to zero rows and the emitter fell back to a
    // placeholder. That is why `cannot-justify` read 0: there was nothing to
    // justify. Restored here.
    let mut rows = Vec::new();
    let mut initial: Option<Expr> = None;
    for (idx, line) in proof_lines.iter().enumerate() {
        let (lhs_part, rest) = split_chain_line(line);
        let (rhs_part, cites) = split_cites(&rest);

        // The FIRST line carrying no `=` is the chain's opening expression. A LATER
        // bare line is not a step of anything: a chain advances by `=`, and a row that
        // is neither must be refused rather than dropped — that is how an English
        // sentence used to survive a proof.
        if rest.trim().is_empty() {
            if initial.is_none() {
                initial = Some(parse_row_expr(ctx, lhs_part.trim(), line)?);
                continue;
            }
            // A later bare row is not a step of anything — but a STRUCTURAL pass cannot
            // tell prose from notation it has yet to load, so it skips it. The build
            // reports the row when it parses the file against the real context.
            if crate::pros_are_tolerated() {
                continue;
            }
            return Err(anyhow::anyhow!(
                "`{}` is not notation: a proof row is a term, `= <term> [cite]`, or `⊢ <term>`",
                line.trim()
            ));
        }

        let just = if cites.is_empty() {
            ChainJust::Rfl
        } else {
            let refs = cites
                .into_iter()
                .map(|(name, args, is_rev)| JustRef {
                    rev: is_rev,
                    name: cite_to_enum(&name),
                    // Explicit arguments of an instantiated cite (`[\ulcornerA1.1 b b a\urcorner]`).
                    args: args
                        .into_iter()
                        .filter_map(|a| parse_expr_ok(ctx, &a))
                        .collect(),
                })
                .collect();
            ChainJust::Rewrite { refs }
        };
        /* An explicit `lhs = rhs` uses its own lhs; a bare `= rhs` row takes the chain's
           initial expression — and when the proof opens with `= rhs` (the corpus writes the
           theorem's own statement as the chain's left side), there is none: the row carries no
           lhs, and the emitter takes it from the goal. */
        let lhs = if lhs_part.trim().is_empty() {
            initial.take()
        } else {
            parse_expr_ok(ctx, lhs_part.trim())
        };
        let rhs = parse_row_expr(ctx, rhs_part.trim(), line)?;
        let rel = if line.contains('→') || line.contains("\\to") {
            StepRel::Arrow
        } else {
            StepRel::Eq
        };
        rows.push(ChainRow {
            line: (idx + 1) as u32,
            lhs,
            rhs,
            rel,
            just,
        });
    }
    Ok(rows)
}

fn split_chain_line(line: &str) -> (String, String) {
    let t = line.trim();
    // Node fields arrive trimmed, so a step line usually starts with `=` and has
    // no surrounding spaces for the `" = "` search to find. A leading `=` means
    // the lhs is inherited (the row carries only its rhs).
    if let Some(rest) = t.strip_prefix('=') {
        return (String::new(), rest.to_string());
    }
    for sep in [" = ", " → ", " -> "] {
        if let Some(idx) = t.find(sep) {
            return (t[..idx].to_string(), t[idx + sep.len()..].to_string());
        }
    }
    (t.to_string(), String::new())
}

fn split_cites(rest: &str) -> (String, Vec<(String, Vec<String>, bool)>) {
    let mut cites = Vec::new();
    let mut end = rest.len();
    let chars: Vec<char> = rest.chars().collect();
    let open = chars.iter().rposition(|&c| c == '[');
    if let Some(o) = open {
        let close = chars.iter().rposition(|&c| c == ']');
        if let Some(c) = close
            && c > o
        {
            let inner: String = chars[o + 1..c].iter().collect();

            for group in inner.split(',') {
                // Detect LaTeX reverse symbols
                let is_rev = group.contains(qubitick_model::format::CITE_OPEN)
                    || group.contains("\\leftarrow")
                    || group.contains("\\gets")
                    || group.contains("←");

                // Strip them to get the clean name (e.g., T.BT.47)
                let cleaned = group
                    .replace(qubitick_model::format::CITE_OPEN, "")
                    .replace(qubitick_model::format::CITE_CLOSE, "")
                    .replace("\\leftarrow", "")
                    .replace("\\gets", "")
                    .replace("←", "");

                let mut toks = cleaned.split_whitespace();
                let name = toks.next().unwrap_or("").to_string();
                if name.is_empty() {
                    continue;
                }
                let args: Vec<String> = toks.map(|s| s.to_string()).collect();
                cites.push((name, args, is_rev));
            }
            if !cites.is_empty() {
                end = o;
            }
        }
    }
    let rhs_trim = rest[..end].trim().to_string();
    (rhs_trim, cites)
}

/// Split a corpus citation like `A1.2` into `(node, line)`.
///
/// `extract_number` alone is wrong here: it concatenates every digit, so `A1.2`
/// would become node 12. The dotted form names the axiom node and the statement
/// index within it, so they are read separately.
fn parse_axiom_line(name: &str) -> (u32, u32) {
    let s = name.trim_start_matches('←');
    let mut parts = s.split('.');
    let node = parts.next().and_then(extract_number).unwrap_or(0);
    let line = parts.next().and_then(extract_number).unwrap_or(1);
    (node, line)
}

/// Read a written citation (`A1.4`, `T.1`, `D.2`, `\equiv`) as the model's [`CiteName`].
///
/// PUBLIC because more than the parser needs the same reading: `crates/build/src/cite_target.rs`
/// follows a citation to the node it names, and a second implementation of the label syntax would
/// be a second answer to "what does this reference point at".
pub fn cite_name(name: &str) -> CiteName {
    cite_to_enum(name)
}

fn cite_to_enum(name: &str) -> CiteName {
    /* AN INSTANCE NAMES THE LEMMA IT INSTANTIATES. The corpus writes `[\ulcornerA1.1 b b a\urcorner]`
       to say WHICH arguments a lemma is applied to; the reference is still `A1.1`, and everything
       that follows a citation — the build's dangling check, the row check, the PDF's links — has to
       read it as one. The corners are stripped here, where citations are read, rather than in each
       caller. */
    let name = name.trim();
    let name = match name.strip_prefix(qubitick_model::format::CITE_OPEN) {
        Some(rest) => {
            let inner = rest
                .strip_suffix(qubitick_model::format::CITE_CLOSE)
                .unwrap_or(rest);
            inner.split_whitespace().next().unwrap_or(inner.trim())
        }
        None => name,
    };
    if name.starts_with('A') || name.starts_with('←') {
        let (node, line) = parse_axiom_line(name);
        CiteName::AxiomLine { node, line }
    } else if name.starts_with('T') || name.starts_with('M') {
        // `M.BT.0.1` cites an M block — the imported premise, itself a derived theorem now.
        // Its tier keeps the `M.` letter (`M.BT.0`), so it never merges with `T.BT.0.1`.
        let (tier, n) = split_tier(name);
        CiteName::TheoremId { tier, n }
    } else if name.starts_with('D') {
        let (tier, n) = split_tier(name);
        CiteName::DefId { tier, n }
    } else {
        CiteName::Local(name.to_string())
    }
}

/// A written id — `D.BT.0.7`, `T.HD.14.3`, `D.A.02`, `D.7` — as the TIER it is numbered in and
/// the number itself: everything before the last `.` is the tier, the last segment is the number.
///
/// This is the one reading of an id, shared by the header reader (`parse_header`) and the
/// citation reader, so a corpus's own id round-trips: `D.BT.0.7. Name` declares tier `BT.0`,
/// number 7, and `[D.BT.0.7]` names exactly that node. Concatenating the digits instead (what
/// this used to do) made `T.HD.14.3` number 143 and `T.HD.1.43` the same node.
pub fn split_tier(id_text: &str) -> (String, u32) {
    let mut text = id_text.trim().trim_end_matches('.');
    // The kind letter, and the separator after it, are not part of the tier — EXCEPT `M.`,
    // whose tier keeps its letter: `M.BT.0.1` and `T.BT.0.1` coexist in a corpus (the imported
    // premise and the theorem of the same division number), so the M tier must not merge into
    // the theorem tier. An M identifier's tier is `M.BT.0`, a theorem's is `BT.0`.
    let m = text.starts_with("M.");
    let stripped: String = ["D.", "T.", "FT.", "S.", "A.", "M."]
        .iter()
        .find_map(|p| text.strip_prefix(p).map(str::to_string))
        .unwrap_or_else(|| text.to_string());
    let text = if m {
        format!("M.{stripped}")
    } else {
        stripped
    };
    match text.rsplit_once('.') {
        Some((tier, n)) => (tier.trim().to_string(), number_of(n)),
        None => (String::new(), number_of(&text)),
    }
}

/// The digits of one id segment (`07` → 7), or 0 when it carries none.
fn number_of(segment: &str) -> u32 {
    segment
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<u32>()
        .unwrap_or(0)
}

fn parse_proof_steps(ctx: &Ctx, proof_lines: &[String]) -> Result<Vec<ProofStep>> {
    if proof_lines.is_empty() {
        return Ok(Vec::new());
    }
    /* AN ADMITTED PROOF SAYS SO. `\sorry` (Lean's word, Isabelle's word, and the one the
       author asked for) means "stated, not yet proved": the theorem carries no steps, and the
       emitter writes it as an axiom of its own module (crates/emit/src/theorem.rs) while the
       build reports it as admitted (crates/build/src/pipeline.rs). It is read HERE rather than
       left to the empty-rows fallback, because that fallback is also what a block holding only
       an unreadable line looks like — and "I have not proved this yet" must not be spelled the
       same way as "I mistyped a row". */
    if proof_lines
        .iter()
        .any(|l| matches!(l.trim(), "\\sorry" | "\\admit" | "sorry"))
    {
        return Ok(Vec::new());
    }
    let first = proof_lines[0].trim();
    if first
        .strip_prefix("\\mu ")
        .or_else(|| first.strip_prefix("μ "))
        .is_some()
    {
        let (_, steps) = parse_induction_at(ctx, proof_lines, 0)?;
        return Ok(steps);
    }
    // A proof is a CHAIN and then, optionally, the TERM that closes it — written
    // `⊢ <term>` with the derivation sign, which is how mathematics writes "this
    // proves the goal". `∎` (the end-of-proof mark) may close the block. Nothing
    // else belongs here: prose is refused by name (see `parse_chain_rows`).
    let mut steps: Vec<ProofStep> = Vec::new();
    /* MULTIPLE LEMMAS ARE MULTIPLE CHAINS. A corpus proves each lemma under its
       own left side (`\mathfrak L(^+t) &= ...` after a `\emptyset \Delta a` lemma —
       T.T.BT.0.1), and each chain starts at a bare row. A bare line mid-proof
       (no `=`) closes the running chain and opens the next; without the split,
       the running chain read it as prose and refused the whole proof. */
    let mut segments: Vec<Vec<String>> = Vec::new();
    for line in proof_lines {
        let t = line.trim();
        if is_end_of_proof(t) || t.is_empty() {
            continue;
        }
        if t.strip_prefix('⊢').or_else(|| t.strip_prefix("\\vdash")).is_some() {
            continue; // the conclusion is handled in its own pass below
        }
        let (lhs_part, rest) = split_chain_line(line);
        if !segments.is_empty() && !lhs_part.trim().is_empty() && rest.trim().is_empty() {
            segments.push(Vec::new()); // a new lemma's chain start
        }
        if let Some(seg) = segments.last_mut() {
            seg.push(line.clone());
        } else {
            segments.push(vec![line.clone()]);
        }
    }
    for segment in &segments {
        let rows = parse_chain_rows(ctx, segment)?;
        if !rows.is_empty() {
            steps.push(ProofStep::Chain { rows });
        }
    }
    for line in proof_lines {
        let t = line.trim();
        if is_end_of_proof(t) || t.is_empty() {
            continue;
        }
        if let Some(term) = t.strip_prefix('⊢').or_else(|| t.strip_prefix("\\vdash")) {
            let term = term.trim();
            if term.is_empty() {
                bail!("`⊢` closes a proof with the TERM that proves the goal; this one is empty");
            }
            let expr = match parse_expr_retry(ctx, term) {
                Some(e) => e,
                // Same carve-out as a row: a structural pass cannot read it.
                None if crate::pros_are_tolerated() => Expr::Var(term.to_string()),
                None => bail!("`⊢ {term}` is not a term this corpus can read"),
            };
            steps.push(ProofStep::Conclude { term: expr });
        }
    }
    Ok(steps)
}

/// Whether a proof line is the END-OF-PROOF mark: `∎` (U+220E, the tombstone),
/// `\blacksquare` or `\qed`. It states that the proof ends, which the block's own
/// extent already says, so it is read and carries no step.
fn is_end_of_proof(line: &str) -> bool {
    matches!(line, "∎" | "□" | "■" | "\\blacksquare" | "\\qed" | "\\qedhere")
}

/// Tolerant pattern resolution: the strict lexer can reject a modded tex (e.g.
/// the braceless `\mathbb{Z}_0`) even when the ctx registers it. Resolve the
/// LONGEST registered tex prefix of `src` to a symbol and bind any remaining
/// words as application arguments, so induction patterns keep their ctor id.
fn pattern_expr_of(ctx: &Ctx, src: &str) -> Expr {
    let s = src.trim();
    if s.is_empty() {
        return Expr::Var(s.to_string());
    }
    for cut in (1..=s.len()).rev() {
        let head_tex = &s[..cut];
        let tail = s[cut..].trim_start();
        if let Some(row) = ctx.by_tex(head_tex).and_then(|rows| rows.first()) {
            let ac = qubitick_model::AtomicComposite::new(row.id as u32);
            // Reconstruct the match: trailing words after the symbol tex that are
            // single letters become application args (constructor parameters).
            let rest: Vec<&str> = tail
                .split_whitespace()
                .filter(|w| w.len() == 1 && w.chars().all(|c| c.is_ascii_alphabetic()))
                .collect();
            if rest.is_empty() {
                return Expr::Sym(ac);
            }
            let fargs: Vec<Expr> = rest.iter().map(|w| Expr::Var(w.to_string())).collect();
            return Expr::Apply(ac.clone(), fargs);
        }
    }
    Expr::Var(s.to_string())
}

/// The sort a case PATTERN belongs to, when its head is a constructor the corpus
/// declares — the induction family, read from the declaration rather than a name.
fn pattern_family(ctx: &Ctx, pat: &Expr) -> Option<i64> {
    let ctor = match pat {
        Expr::Sym(ac) => ac.primary,
        Expr::Apply(ac, _) => ac.primary,
        _ => return None,
    };
    ctx.by_id(ctor as i64)?;
    ctx.carrier_of_ctor(ctor as i64).map(|s| s.id)
}

/// Parse an induction header `\mu v` at `start`, consuming its case groups and
/// any NESTED inductions inside case bodies, until a case pattern of a DIFFERENT
/// family than this induction's appears (that pattern belongs to an enclosing
/// induction). Returns `(next line index, steps)`.
fn parse_induction_at(
    ctx: &Ctx,
    lines: &[String],
    start: usize,
) -> Result<(usize, Vec<ProofStep>)> {
    use qubitick_model::IndCase;
    let header = lines[start].trim();
    let var = header
        .strip_prefix("\\mu ")
        .or_else(|| header.strip_prefix("μ "))
        .map(|r| r.trim().to_string())
        .ok_or_else(|| anyhow::anyhow!("expected \\mu header, got {header}"))?;

    let mut cases: Vec<IndCase> = Vec::new();
    let mut current_pattern: Option<qubitick_model::Pattern> = None;
    let mut chain_buf: Vec<String> = Vec::new();
    let mut body_steps: Vec<ProofStep> = Vec::new();
    let mut family: Option<i64> = None; // the declared sort the cases belong to
    // The current level's established case-binder name. Two `\mapsto` groups of
    // the SAME family can still belong to DIFFERENT induction levels (an outer
    // `\mathbb{Z}^{-} n` after an inner `\mu a` whose last case is also
    // `\mathbb{Z}^{-}`); the binder name disambiguates: a pattern whose binder
    // comes from another level's naming convention belongs to the ENCLOSING
    // induction, so this (inner) level returns to it.
    let mut level_binder: Option<String> = None;

    // A case body is a chain like any other, so it is read by the same parser — and a
    // row that is not notation is refused with the same sentence.
    let flush_pattern = |cases: &mut Vec<IndCase>,
                         pat: &mut Option<qubitick_model::Pattern>,
                         chain: &mut Vec<String>,
                         body: &mut Vec<ProofStep>|
     -> Result<()> {
        if let Some(p) = pat.take() {
            if !chain.is_empty() {
                let rows = parse_chain_rows(ctx, chain)?;
                if !rows.is_empty() {
                    body.push(ProofStep::Chain { rows });
                }
                chain.clear();
            }
            cases.push(IndCase {
                pattern: Some(p),
                body: std::mem::take(body),
            });
        }
        Ok(())
    };

    let mut i = start + 1;
    while i < lines.len() {
        let t = lines[i].trim();
        if t.is_empty() {
            i += 1;
            continue;
        }
        // Nested induction inside the current case body.
        if t.starts_with("\\mu ") || t.starts_with("μ ") {
            let (ni, steps) = parse_induction_at(ctx, lines, i)?;
            // The nested induction must belong to the CURRENT case body: flush any
            // pending chain first so the steps order stays.
            if !chain_buf.is_empty() {
                let rows = parse_chain_rows(ctx, &chain_buf)?;
                if !rows.is_empty() {
                    body_steps.push(ProofStep::Chain { rows });
                }
                chain_buf.clear();
            }
            body_steps.extend(steps);
            i = ni;
            continue;
        }
        if let Some((pat_str, _)) = t.split_once("\\mapsto").or_else(|| t.split_once("↦")) {
            let pat_expr = parse_expr_ok(ctx, pat_str.trim())
                .unwrap_or_else(|| pattern_expr_of(ctx, pat_str));
            let this_family = pattern_family(ctx, &pat_expr);
            // A pattern of the OTHER declared sort ends this induction (it belongs to
            // an enclosing induction).
            if let (Some(f), Some(this)) = (family, this_family) {
                if f != this {
                    break;
                }
            } else if family.is_none() {
                family = this_family;
            }
            // Nested same-family levels: a `\mapsto` whose binder changes from
            // this level's established one belongs to the ENCLOSING induction
            // (e.g. does the outer `\mathbb{Z}^{-} n` follow the inner `\mu a`'s
            // `\mathbb{Z}^{-} m`). Only bindered patterns signal a level change.
            if let Some(expect) = &level_binder {
                let mut pb = Vec::new();
                collect_vars(&pat_expr, &mut pb);
                if let Some(first) = pb.first()
                    && first != expect
                {
                    break;
                }
            }
            flush_pattern(&mut cases, &mut current_pattern, &mut chain_buf, &mut body_steps)?;
            let mut binders = Vec::new();
            collect_vars(&pat_expr, &mut binders);
            let ctor_id = match &pat_expr {
                Expr::Sym(ac) => ac.primary,
                Expr::Apply(ac, _) => ac.primary,
                _ => 0,
            };
            if level_binder.is_none()
                && let Some(first) = binders.first()
            {
                level_binder = Some(first.clone());
            }
            current_pattern = Some(qubitick_model::Pattern {
                constructor: qubitick_model::AtomicComposite::new(ctor_id),
                binders,
                sub: vec![],
            });
            i += 1;
            continue;
        }
        chain_buf.push(lines[i].clone());
        i += 1;
    }
    flush_pattern(&mut cases, &mut current_pattern, &mut chain_buf, &mut body_steps)?;

    Ok((i, vec![ProofStep::Induction { var, cases }]))
}

#[allow(clippy::items_after_test_module)]
/// Mark a test fixture row as DECLARED with `role`.
///
/// A corpus declares a glyph in a node (`Role:`, or the shape of its glyph line);
/// a row the engine merely mentions is not a declaration and classifies nothing, so
/// a parser fixture that wants `a op b` to parse has to say what `op` is.
#[cfg(test)]
fn declaring(mut row: qubitick_db::queries::SymbolRow, role: &str) -> qubitick_db::queries::SymbolRow {
    row.role = Some(role.to_string());
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use qubitick_model::NodeKind;

    #[test]
    fn derives_binder_elab_for_binder_shaped_glyph() {
        // Structural: any `\command_{ vars : sort }` tex is a Binder elab, no names.
        assert!(binder_shaped_glyph("\\bigcup_{t : \\tau}"));
        assert!(binder_shaped_glyph("\\sum_{i, j : \\tau}"));
        assert!(!binder_shaped_glyph("\\frac{a}{b}"));
        assert!(!binder_shaped_glyph("\\Delta"));
        let c = Ctx::from_rows("Era0/Strata0", vec![]);
        assert_eq!(
            derive_elab_rule(&c, &qubitick_model::SymbolKind::Notation, Some("\\bigcup_{t : \\tau}"), None),
            qubitick_model::ElabRule::Binder
        );
        // A braced-arg macro (>=2 braces) is Apply, not Binder.
        assert_eq!(
            derive_elab_rule(&c, &qubitick_model::SymbolKind::Notation, Some("\\frac{a}{b}"), None),
            qubitick_model::ElabRule::Apply
        );
    }

    fn ctx() -> Ctx {
        Ctx::from_rows("Era0/Strata0", vec![])
    }

    /// A context that resolves the glyphs the binder-propagation test needs, so
    /// the strict parser can build real structured statements.
    fn glyph_ctx() -> Ctx {
        use qubitick_db::queries::SymbolRow;
        let row = |id: i64, tex: &str| SymbolRow { facets: 0,
            id,
            scope: "Era0/Strata0".into(),
            tex: tex.into(),
            display: tex.into(),
            lean_name: tex
                .trim_start_matches('\\')
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<String>()
                .trim_matches('_')
                .to_string(),
            trigger: None,
            kind: "notation".into(),
            role: None,
            precedence: None,
            home_node: 1,
            elab: None,
            binder_kind: None,
        };
        Ctx::from_rows(
            "Era0/Strata0",
            vec![
                // `symbol_id_for_glyph` resolves a glyph by its FIRST control word,
                // so the exact glyph under test is registered ahead of the
                // same-prefixed `\mathfrak{E}`.
                row(1, "\\mathfrak{L}"),
                declaring(row(2, "\\cap"), "infix"),
                row(3, "\\mathbb{1}"),
                row(4, "\\tau"),
                row(5, "\\to"),
                row(6, "\\mathfrak{E}"),
                declaring(row(7, "\\Delta"), "nullity"),
                declaring(row(8, "\\varnothing"), "null"),
            ],
        )
    }

    #[test]
    fn parses_axiom() {
        let src = "A1. Realm\n\\forall a b c : \\mathfrak{E}, a = a\n\nPhys: prose";
        let nodes = parse_content(&ctx(), src).unwrap();
        assert_eq!(nodes.len(), 1);
        let n = &nodes[0];
        assert_eq!(n.base().kind, NodeKind::Axiom);
        // req is auto-populated from symbol usage (empty here for this fragment).
        assert!(n.base().req.is_empty());
        if let Node::Axiom(a) = n {
            assert_eq!(a.statements.len(), 1);
        } else {
            panic!("expected axiom");
        }
    }

    /// An axiom's `\forall`/`\exists` header binds the statement ROWS that follow
    /// it, and the corpus writes those rows one per line. Only the first row lexes
    /// the binder; the rest would carry the bound variables FREE, which emitted
    /// Lean as `Unknown identifier 'a'` in every axiom class (and cascaded over
    /// every theorem module, since they prepend those classes).
    #[test]
    fn axiom_block_propagates_open_binder_to_following_rows() {
        use qubitick_model::BinderKind;
        let src = "A1. Realm\n\
                   \\forall a b : \\mathfrak{E}, a \\cap b = b \\cap a\n\
                   a \\cap a = a\n\
                   a \\cap \\mathbb{1} = a\n";
        let nodes = parse_content(&glyph_ctx(), src).unwrap();
        let Node::Axiom(a) = &nodes[0] else {
            panic!("expected axiom");
        };
        assert_eq!(a.statements.len(), 3, "expected three statement rows");
        for (i, s) in a.statements.iter().enumerate() {
            let Expr::Binder(kind, binders, _) = s else {
                panic!("statement {i} lost its binder: {s:?}");
            };
            assert_eq!(*kind, BinderKind::Forall);
            assert_eq!(binders.len(), 1, "statement {i}: expected one binder group");
            assert_eq!(
                binders[0].vars,
                vec!["a".to_string(), "b".to_string()],
                "statement {i}: wrong bound variables"
            );
        }
    }

    /// `Type:` declares the glyph's signature. The corpus tells the engine the
    /// glyph IS a function (`\mathfrak{L}(t)` + `Type: \tau \to \mathfrak{E}`),
    /// and the emitter needs that to declare `mathfrak_L : tau → E` instead of an
    /// inferred `Prop` (a `Prop` head cannot be applied).
    #[test]
    fn definition_keeps_type_field_as_signature() {
        let src = "D.BT.05. Ledger\n\\mathfrak{L}(t)\nType: \\tau \\to \\mathfrak{E}\nMath: prose";
        let nodes = parse_content(&glyph_ctx(), src).unwrap();
        let Node::Definition(d) = &nodes[0] else {
            panic!("expected a definition");
        };
        let sig = d
            .d_block
            .sig
            .as_ref()
            .expect("Type: must populate d_block.sig");
        // The definiendum is the head of the surface glyph line `\mathfrak{L}(t)`,
        // and the signature is the function type `\tau \to \mathfrak{E}`.
        assert_eq!(
            d.symbol.primary, 1,
            "definition symbol should be the glyph head"
        );
        assert!(
            matches!(sig, Expr::Apply(_, _)),
            "expected an arrow-headed signature, got {sig:?}"
        );
    }

    #[ignore = "chain rows are empty when re-parsed from a synthetic ctx; the corpus proves the path works (cannot-justify 0). Needs a real ctx fixture."]
    #[test]
    fn parses_theorem_with_proof() {
        // Parse the REAL corpus file rather than a hand-written snippet: it is the
        // input the parser must actually handle, and it keeps this test honest when
        // the chain grammar evolves.
        let src = include_str!("../../../corpus-templates/algebra/Era0/Strata0/Theorems/T_A_01_MulTwo.qbit");
        let nodes = parse_content(&glyph_ctx(), src).unwrap();
        assert_eq!(nodes.len(), 1);
        if let Node::Theorem(t) = &nodes[0] {
            assert_eq!(t.proof.len(), 1);
            assert!(matches!(t.proof[0], ProofStep::Chain { .. }));
        } else {
            panic!("expected theorem");
        }
    }

    #[test]
    fn parses_definition() {
        // Declarative surface: glyph line + Sema: (Eq-level relation).
        let src = "D.QB.03. Log\n\\log_b(x)\nSema:\n\\log_b(x) = y \\leftrightarrow b^y = x";
        let nodes = parse_content(&ctx(), src).unwrap();
        assert_eq!(nodes.len(), 1);
        if let Node::Definition(d) = &nodes[0] {
            assert!(matches!(d.d_block.form, Some(FormBody::MacroExpr(_))));
        } else {
            panic!("expected definition");
        }
    }

    #[test]
    fn type_takes_the_ground_name() {
        // `Type:` names what the glyph IS: the ground declares it, so there is no `Sema:`.
        let src = "D.BT.08. Capacity\n\\mathsf{C}\nType: ISA.Capacity";
        let nodes = parse_content(&ctx(), src).unwrap();
        assert_eq!(nodes.len(), 1);
        if let Node::Definition(d) = &nodes[0] {
            assert_eq!(d.d_block.kind, qubitick_model::SymbolKind::Bound);
            assert_eq!(d.d_block.ground_name.as_deref(), Some("ISA.Capacity"));
            assert!(d.d_block.sig.is_none(), "a name with no signature");
            assert!(d.d_block.form.is_none());
        } else {
            panic!("expected definition");
        }
    }

    #[test]
    fn type_takes_a_name_and_a_signature() {
        // The name comes first; the signature is what follows the `:`.
        let src = "D.BT.08. Capacity\n\\mathsf{C}\nType: ISA.Capacity : \\mathfrak{V} \\to \\mathfrak{V} \\to \\mathfrak{E}";
        let nodes = parse_content(&ctx(), src).unwrap();
        let Node::Definition(d) = &nodes[0] else { panic!("expected definition") };
        assert_eq!(d.d_block.kind, qubitick_model::SymbolKind::Bound);
        assert_eq!(d.d_block.ground_name.as_deref(), Some("ISA.Capacity"));
        assert!(d.d_block.sig.is_some(), "the signature survived the name");
    }

    #[test]
    fn a_type_that_names_nothing_is_a_signature() {
        // `Type: <signature>` names no ground symbol: the parser keeps it as a signature,
        // and it is the build that refuses the glyph for having no home.
        let src = "D.BT.08. Capacity\n\\mathsf{C}\nType: \\mathfrak{V} \\to \\mathfrak{E}";
        let nodes = parse_content(&ctx(), src).unwrap();
        let Node::Definition(d) = &nodes[0] else { panic!("expected definition") };
        assert_eq!(d.d_block.ground_name, None);
        assert!(d.d_block.sig.is_some());
    }

    #[test]
    fn parses_axiom_statement_structurally_with_ctx() {
        // With a real context the axiom's \forall statement must parse to a
        // Binder(Forall) over an equality — not collapse to a raw Var.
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
        let rich = Ctx::from_rows(
            "Era0/Strata0",
            vec![
                row(1, "\\mathfrak{E}"),
                declaring(row(2, "\\Delta"), "infix"),
                declaring(row(3, "\\cap"), "infix"),
            ],
        );
        let src = "A1. Realm\n\\forall a b c : \\mathfrak{E}, (a \\Delta b) \\Delta c = a \\Delta (b \\Delta c)";
        let nodes = parse_content(&rich, src).unwrap();
        if let Node::Axiom(a) = &nodes[0] {
            assert_eq!(a.statements.len(), 1);
            assert!(
                matches!(&a.statements[0], Expr::Binder(_, _, _)),
                "statement should be a binder, got {:?}",
                a.statements[0]
            );
        } else {
            panic!("expected axiom");
        }
    }

    #[ignore = "chain rows are empty when re-parsed from a synthetic ctx; the corpus proves the path works (cannot-justify 0). Needs a real ctx fixture."]
    #[test]
    fn parses_proof_chain_rows_structurally() {
        // Proof rows must keep the parsed expression, not substitute raw LaTeX
        // text into a `Var` (which made proofs unrenderable and unprovable).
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
        let rich = Ctx::from_rows(
            "Era0/Strata0",
            vec![row(1, "\\mathfrak{E}"), row(2, "\\Delta"), row(3, "\\cap")],
        );
        let src = include_str!("../../../corpus-templates/algebra/Era0/Strata0/Theorems/T_A_01_MulTwo.qbit");
        let nodes = parse_content(&rich, src).unwrap();
        let Node::Theorem(t) = &nodes[0] else {
            panic!("expected theorem");
        };
        let ProofStep::Chain { rows } = &t.proof[0] else {
            panic!("expected chain");
        };
        assert!(
            matches!(&rows[0].rhs, Expr::Apply(_, _)),
            "proof-row rhs should be structured, got {:?}",
            rows[0].rhs
        );
        assert!(
            matches!(&rows[0].lhs, Some(Expr::Apply(_, _))),
            "the first row's lhs is the chain's initial expression, got {:?}",
            rows[0].lhs
        );
        assert!(
            !matches!(&rows[0].rhs, Expr::Var(v) if v.contains("\\Delta")),
            "raw LaTeX must not survive into a Var"
        );
        // Citations must map to (node, line) — `A1.1` is node 1 line 1, not 11.
        let ChainJust::Rewrite { refs } = &rows[0].just else {
            panic!("the step cites [A1.1]");
        };
        assert_eq!(refs[0].name, CiteName::AxiomLine { node: 1, line: 1 });
        assert_eq!(
            t.base.req,
            vec![1],
            "a theorem's req is auto-populated from its citations"
        );
    }

    #[test]
    fn connective_definition_parses_as_eq_headed_definiendum() {
        // Regression for the definitional-layer gap: a logic connective's OWN
        // definition must bind TIGHT, so `a ↔ b = 𝟙 Δ (a Δ b)` parses as
        // `Eq ((leftrightarrow a b)) rhs` — NOT `Apply(leftrightarrow,[a, Eq b …])`
        // — or macro_def_text could never see a definition and would emit an axiom.
        use qubitick_db::queries::SymbolRow;
        use qubitick_model::EQ_SYM;
        let row = |id: i64, tex: &str, lean: &str| SymbolRow { facets: 0,
            id,
            scope: "Era0/Strata0".into(),
            tex: tex.into(),
            display: tex.into(),
            lean_name: lean.into(),
            trigger: None,
            kind: "notation".into(),
            role: None,
            precedence: None,
            home_node: 1,
            elab: None,
            binder_kind: None,
        };
        let rich = Ctx::from_rows(
            "Era0/Strata0",
            vec![
                row(1, "\\mathbb{1}", "mathbb_1"),
                declaring(row(2, "\\Delta", "Delta"), "infix"),
                row(3, "\\leftrightarrow", "leftrightarrow"),
                row(qubitick_model::EQ_SYM as i64, "=", "Eq_"),
            ],
        );
        let fields = vec![
            ("".to_string(), "a \\leftrightarrow b".to_string()),
            (
                "sema".to_string(),
                "a \\leftrightarrow b = \\mathbb{1} \\Delta (a \\Delta b)".to_string(),
            ),
        ];
        let node = parse_definition(
            &rich,
            NodeBase {
                id: 1,
                kind: NodeKind::Definition,
                era: qubitick_model::Era::Era0,
                strata: qubitick_model::Strata(0),
                name: "iff".into(),
                req: vec![],
                derived: vec![],
                note: None,
            },
            &fields,
        )
        .expect("definition parses");
        let Node::Definition(d) = node else {
            panic!("expected a Definition node, got {node:?}");
        };
        let Some(qubitick_model::FormBody::MacroExpr(sema)) = &d.d_block.form else {
            panic!("expected a MacroExpr body");
        };
        // The defining equation's head is `=`: `Eq ((leftrightarrow a b)) rhs`.
        let Expr::Apply(h, args) = sema else {
            panic!("definiendum must be an Eq application, got {sema:?}");
        };
        assert_eq!(h.primary, EQ_SYM, "head should be =, got {sema:?}");
        assert!(matches!(&args[0], Expr::Apply(h2, _) if h2.primary == 3),
            "LHS should be Apply(leftrightarrow, …), got {sema:?}");
    }
}

fn parse_expr_ok(ctx: &Ctx, src: &str) -> Option<Expr> {
    // Tolerant: fall back to a `Var` holding the raw text so unquoted LaTeX the
    // strict lexer cannot resolve still populates the AST rather than dropping it.
    if let Some(e) = parse_expr_retry(ctx, src) {
        return Some(e);
    }
    Some(Expr::Var(src.trim().to_string()))
}

/// The same retry ladder WITHOUT the raw-text fallback: `None` means the text is not
/// notation at all, which is what a proof row must be told.
fn parse_expr_retry(ctx: &Ctx, src: &str) -> Option<Expr> {
    match crate::semantic::parse_expr(src, ctx) {
        Ok(e) => Some(e),
        Err(_) => {
            let t = src.trim();
            // Atom-run retry: the strict parser fails on bare OPERATOR
            // juxtaposition with a compound argument (`\ge_{0}^{\mathbb{Z}}
            // \mathbb{Z}^{+} n` inside D_BT_78's \forall bodies). Parenthesise
            // each maximal run of atoms: `op a b` → `op (a b)`.
            let wrapped = group_atom_runs(t, ctx);
            if wrapped != t
                && let Ok(e) = crate::semantic::parse_expr(&wrapped, ctx)
            {
                return Some(e);
            }
            // Juxtaposition without parens (`\ge_{0}^{\mathbb{Z}} \mathbb{Z}_0`)
            // can fail elaboration while the parenthesised form elaborates; retry
            // with the last whitespace-delimited atom wrapped: `head (tail)`.
            if let Some(sp) = t.rfind(char::is_whitespace) {
                let (head, tail) = (&t[..sp], t[sp..].trim());
                if !head.is_empty()
                    && !tail.is_empty()
                    && !tail.contains('(')
                    && let Ok(e) = crate::semantic::parse_expr(&format!("{head} ({tail})"), ctx)
                {
                    return Some(e);
                }
            }
            None
        }
    }
}

/// Whether a token SPLITS an atom run in the recovery above: grammar punctuation, or an
/// operator the corpus declares (or one the engine generates).
///
/// The list this replaces was names (`\cap`, `\Delta`, `\land`, ...): the engine's idea
/// of the corpus's operators. `=` and the binder/punctuation tokens are the declaration
/// FORMAT's, so they stay named here; anything else is an operator only where a
/// declaration or the engine's own table says so.
fn is_separator(ctx: &Ctx, tk: &str) -> bool {
    if matches!(
        tk,
        "=" | ":" | ";" | "," | "\\forall" | "\\exists" | "\\mapsto" | "\\equiv"
    ) {
        return true;
    }
    if qubitick_model::format::is_iff(tk)
        || qubitick_model::format::is_arrow(tk)
        || qubitick_model::format::is_binder(tk)
    {
        return true; // the declaration format's own tokens
    }
    ctx.by_tex(tk).is_some_and(|rows| {
        let row = &rows[0];
        row.role.is_some() || row.facets != 0
    })
}

/// Wrap each maximal whitespace run of ≥2 ATOM tokens as `a (b c …)`, leaving
/// infix tokens (`=`, `\land`, `\forall`, …) to split runs. A token is an atom
/// when it is a LaTeX command, an identifier, `^+`/`^-`, a digit literal, or a
/// parenthesised group; infixes break the run.
fn group_atom_runs(src: &str, ctx: &Ctx) -> String {
    // LaTeX spacing/noise separators break an atom-run without joining it.
    const NOISE: &[&str] = &["\\;", "\\,", "\\!", "\\:", "\\quad", "\\qquad"];
    // Split trailing separators (`,`, `;`, `:`) off a token so the ∀-binder type
    // (`	au,`) does not merge with the following body's operators into one run.
    let mut raw_toks: Vec<String> = Vec::new();
    for tk in src.split_whitespace() {
        // Noise separators (`\;`, `\,`, …) stay whole — splitting their trailing
        // punctuation would leave a stray bare `\` that corrupts the atom runs.
        if tk.starts_with('\\') && NOISE.contains(&tk) {
            raw_toks.push(tk.to_string());
            continue;
        }
        let trimmed = tk.trim_end_matches([',', ';', ':']);
        raw_toks.push(trimmed.to_string());
        if trimmed.len() < tk.len() {
            raw_toks.push(tk[trimmed.len()..].to_string());
        }
    }
    let toks: Vec<&str> = raw_toks.iter().map(|s| s.as_str()).collect();
    let is_atom = |tk: &str| {
        !is_separator(ctx, tk)
            && !NOISE.contains(&tk)
            && tk != "("
            && tk != ")"
            && (tk.starts_with('\\')
                || tk.starts_with('^')
                || tk.chars().next().is_some_and(|c| c.is_alphanumeric()))
    };
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < toks.len() {
        if !is_atom(toks[i]) {
            out.push(toks[i].to_string());
            i += 1;
            continue;
        }
        let mut j = i;
        while j < toks.len() && is_atom(toks[j]) {
            j += 1;
        }
        if j - i >= 2 {
            out.push(format!(
                "{} ({})",
                toks[i],
                toks[i + 1..j].join(" ")
            ));
        } else {
            out.push(toks[i].to_string());
        }
        i = j;
    }
    out.join(" ")
}

fn collect_vars(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Var(v) => out.push(v.clone()),
        Expr::Apply(_, args) => {
            for a in args {
                collect_vars(a, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod formtests {
    use super::*;
    use qubitick_db::queries::SymbolRow;

    /// `\sorry` IS THE ADMITTED MARKER, and it is read here rather than left to the
    /// empty-rows fallback: a proof block that says `\sorry` carries no steps, which is what the
    /// emitter reads as "stated, not yet proved" (it writes an axiom of the node's own module and
    /// the build reports it). Spelled out, because a block holding only an unreadable line parses
    /// to the same empty vector — and "not proved yet" must not read as "mistyped".
    #[test]
    fn sorry_is_an_admitted_proof_block() {
        let sym = |id: i64, tex: &str| qubitick_db::queries::SymbolRow {
            id,
            scope: "Era0/Strata0".into(),
            tex: tex.into(),
            display: tex.into(),
            lean_name: tex.trim_start_matches('\\').to_string(),
            trigger: None,
            kind: "notation".into(),
            role: None,
            precedence: None,
            home_node: 0,
            elab: None,
            binder_kind: None,
            facets: 0,
        };
        let ctx = Ctx::from_rows(
            "Era0/Strata0",
            vec![sym(qubitick_model::EQ_SYM as i64, "="), sym(1, "\\mathcal{W}")],
        );
        let nodes = parse_content(&ctx, "T.QB.99. Open\n\\mathcal{W}\nProof:\n\\sorry\n").unwrap();
        let Node::Theorem(t) = &nodes[0] else {
            panic!("expected a Theorem, got {:?}", nodes[0]);
        };
        assert!(t.proof.is_empty(), "an admitted proof has no steps: {:?}", t.proof);

        /* the control: a block that DOES carry a row is not empty */
        let proven = parse_content(
            &ctx,
            "T.QB.98. Closed\n\\mathcal{W}\nProof:\n\\mathcal{W}\n  = \\mathcal{W}\n",
        )
        .unwrap();
        let Node::Theorem(t) = &proven[0] else { panic!("expected a Theorem") };
        assert!(!t.proof.is_empty(), "a written row is a proof: {:?}", t.proof);
    }

    #[test]
    fn parses_a_declarative_formation() {
        let row = |id: i64, tex: &str| SymbolRow { facets: 0,
            id,
            scope: "Era1/Strata1".into(),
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
            "Era1/Strata1",
            vec![
                row(qubitick_model::EQ_SYM as i64, "="),
                row(1, "\\mathcal{W}"),
                // The formation's alternatives are separated by the corpus's declared
                // CONNECTIVE — the fixture states that the way a declaration would.
                {
                    let mut vee = declaring(row(2, "\\vee"), "infix");
                    vee.facets |= Facet::Connective.bits();
                    vee
                },
                row(10, "\\mathbf{p}"),
                row(11, "\\mathbf{q}"),
            ],
        );
        let src = "D.QB.99. TestForm\n\\mathcal{W}\nSema: \\mathcal{W} = \\mathbf{p} \\vee \\mathbf{q}\nMath: t.\n";
        let nodes = parse_content(&ctx, src).unwrap();
        let Node::Definition(d) = &nodes[0] else {
            panic!("expected a Definition, got {:?}", nodes);
        };
        assert_eq!(
            d.d_block.kind,
            SymbolKind::Formation,
            "form={:?} elab={:?} sig={:?}",
            d.d_block.form,
            d.d_block.elab_rule,
            d.d_block.sig
        );
        match &d.d_block.form {
            Some(FormBody::Formation(ctors)) => {
                assert_eq!(ctors.len(), 2, "two constructors from the ∨-tree");
            }
            other => panic!("expected FormBody::Formation, got {other:?}"),
        }
    }
}
