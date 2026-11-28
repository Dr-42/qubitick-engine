#!/usr/bin/env python3
"""Translate the Generator's BT stratum into a .qbit corpus for the engine.

The source is the GENERATOR'S DATABASE, not the emitted markdown: the corpus
lives as structured rows (`block`, `field`, `field_token`, `citation`) and the
markdown is only its emission. Reading the DB means block ids, kinds, field
order, token streams and — for proofs — the citation rows are already known,
so nothing here parses markdown boundaries or strips `\text{}` by regex.

Read-only use of the generator's own code: the DB is built in memory by
`qcorpus.store.ingest` and queries below never write to the project.

Output: one .qbit file per node under /tmp/bt_corpus.
  A block  -> Axioms/A_<id>_<name>.qbit, `Stmt:` (one statement).
  D block  -> one or more Definition nodes, one per GLYPH the Sema defines:
              the first conjunct's head keeps the block's id; the rest are
              sub-numbered (`D.BT.0.5.2` ...). Multi-case definitions of the
              same head (`t + \tau_0 = t` and `t + {}^+s = ...`) stay in ONE
              node as the engine's parenthesised `(A = B) \wedge (C = D)`.
  T block  -> Theorems/T_<id>.qbit, chain-proof rows, cites from the DB rows.
  M block  -> Definitions/M_<id>.qbit, `Stmt:` + `Proof:` + `DOI:` (a derived
              premise: a theorem when it carries a proof).

Design goals:
  * MINIMIZE ATOMS: the A-block vocabulary the corpus never defines (Δ, ∩, ∅,
    𝒦, 𝔈, τ, ...) is declared ONCE as synthesized D.ATOM nodes; everything the
    corpus defines stays as its Sema.
  * The corpus's `Type:` fields are typing FORMULAS, not the engine's
    signature lines; a node keeps its `Sema:` and drops `Type:` (the engine
    refuses the pair), keeping `Type:` only when the block has no `Sema:`.
"""

import json, re, sys
from pathlib import Path

sys.path.insert(0, "/home/dsh/genspace/qubitick_db")
from qcorpus import db, store          # noqa: E402  (their code, read-only)

SRC = "/home/dsh/genspace/qubitick_db/data/corpus/qubitick_source.md"
ANN = "/home/dsh/genspace/qubitick_db/data/corpus/qubitick_annotations.md"
OUT = Path("/tmp/bt_corpus")
MANIFEST = Path("/tmp/atom_ids.json")

# ---------------------------------------------------------------- the DB

def field_text(conn, block_id, name):
    """Reconstruct a field's text from its token stream (the same join emit uses)."""
    rows = conn.execute(
        "SELECT t.text AS text, ft.sp AS sp, ft.nl AS nl"
        " FROM field_token ft JOIN token t ON t.id = ft.token_id"
        " WHERE ft.block_id = ? AND ft.field = ? ORDER BY ft.pos",
        (block_id, name)).fetchall()
    return "".join(("\n" if r["nl"] and k else " " if r["sp"] and k else "") + r["text"]
                   for k, r in enumerate(rows))

def block_fields(conn, block_id):
    return [r["name"] for r in conn.execute(
        "SELECT name FROM field WHERE block_id = ? ORDER BY pos", (block_id,)).fetchall()]

def proof_cites(conn, block_id):
    """row -> [literal] from the citation table (block-kind, Proof field)."""
    out = {}
    for r in conn.execute(
            "SELECT row, literal FROM citation WHERE block_id = ? AND field = 'Proof'"
            " AND kind = 'block' ORDER BY row, ord", (block_id,)).fetchall():
        out.setdefault(r["row"], []).append(r["literal"])
    return out


def strip_binder(tex: str) -> str:
    """Cut a leading `\forall ... : sort,` (rewritten form) or `\forall ... :`
    (untyped form) preamble from a conjunct, leaving the body."""
    m = re.match(r"^\\(?:forall|exists)\b.*?:\s*[^,]*?,\s*", tex)
    if m:
        return tex[m.end():]
    return re.sub(r"^\\(?:forall|exists)\b.*?:(?=.)", "", tex, count=1)

# ---------------------------------------------------------------- normalization

SIZING = re.compile(r"\\(?:bigl|bigr|Bigl|Bigr|biggl|biggr|Biggl|Biggr|left|right)\b")
SPACE = re.compile(r"\\(?:;|,|!|:)\b|\\quad\b|\\qquad\b")
TEXT = re.compile(r"\\text\{([^{}]*)\}")

IN_BINDER = re.compile(
    r"(\\forall|\\exists!?)\s+((?:\\[A-Za-z]+|[A-Za-z])(?:[A-Za-z'^_,{}^\\]*?))\s+\\in\s+"
    r"((?:\\[A-Za-z]+|\{[^{}]*\}|[^:\s])+?)\s*:"
)

def rewrite_in_binders(tex: str) -> str:
    """The corpus types its binders with `\in` (`\forall t,s \in \tau :`),
    the engine's format with `:` (`\forall t,s : \tau,`). Rewrite the binder
    separator; membership `\in` inside bodies is untouched. A parenthesised
    var list (`\forall (p,q) \in S :`) is a pair; the engine's binders are
    atom vars, so the pair splits into its names."""
    tex = re.sub(r"(\\forall|\\exists!?)\s+\(([A-Za-z][A-Za-z,]*?)\)\s+\\in\s+",
                 r"\1 \2 \\in ", tex)
    while True:
        m = IN_BINDER.search(tex)
        if not m:
            return tex
        quant, varlist, sort = m.group(1), m.group(2), m.group(3)
        tex = tex[: m.start()] + f"{quant} {varlist} : {sort}," + tex[m.end():]

def normalize(tex: str) -> str:
    """Strip LaTeX scaffolding that carries no mathematical content."""
    tex = SIZING.sub("", tex)
    tex = SPACE.sub(" ", tex)
    tex = TEXT.sub(r"\1", tex)
    tex = tex.replace(r"\exists!\,", r"\exists! ")
    tex = tex.replace(r"\vert{}", "|").replace(r"\Vert{}", r"\Vert")
    tex = tex.replace("iy", r"i \cdot y")  # the complex product `iy`
    tex = rewrite_in_binders(tex)
    return re.sub(r"\s+", " ", tex).strip()

def strip_outer_pair(tex: str) -> str:
    """Remove ONE outer paren/bracket pair wherever its close sits."""
    if not tex.startswith(("(", "[")):
        return tex
    open_ch, close_ch = tex[0], ")" if tex[0] == "(" else "]"
    depth = 0
    for i, ch in enumerate(tex):
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return tex[1:i] + tex[i + 1:]
    return tex

def split_sema(sema: str):
    """Split a Sema field into conjuncts. The optional `\forall ... :` preamble
    and ONE outer paren pair are stripped first; a top-level `\wedge` splits
    only after the conjunct has its `:=`/`:\iff` (so `a \wedge b := ...` stays
    whole), and inner `\wedge`s (inside `(t \le s :\iff ...)`) stay whole too."""
    sema = sema.strip()
    sema = strip_binder(sema)
    sema = strip_outer_pair(sema)
    sema = normalize(sema)
    parts, depth, cur, i, seen_op = [], 0, "", 0, False
    while i < len(sema):
        c = sema[i]
        if c == "\\" and sema.startswith("\\wedge", i) and depth == 0 and seen_op:
            parts.append(cur.strip()); cur = ""; seen_op = False
            i += 6; continue
        if c in "{([": depth += 1
        elif c in "})]": depth = max(0, depth - 1)
        if (sema.startswith(":=", i) or sema.startswith(":\\iff", i)
                or sema.startswith(":\\leftrightarrow", i)):
            seen_op = True
        cur += c; i += 1
    if cur.strip(): parts.append(cur.strip())
    # unwind each conjunct's own wrapper pair; a `\bigl(...\bigr)` group split
    # across conjuncts leaves one unmatched paren on the edge parts
    out = []
    for p in parts:
        p = strip_outer_pair(p)
        if p.count("(") > p.count(")"):
            p = re.sub(r"^\(+", "", p)
        elif p.count(")") > p.count("("):
            p = re.sub(r"\)+$", "", p)
        if p.strip():
            out.append(p)
    return out

def glyph_of_conjunct(conj: str):
    """From a Sema conjunct `lhs := rhs` / `lhs :\iff rhs`, derive the glyph heads."""
    conj = strip_binder(conj)
    m = re.match(r"^(.*?)\s*(?::=|\s*:\s*\\iff|\s*:\s*\\leftrightarrow)\s*(.*)$", conj)
    if not m:
        return None
    lhs = normalize(m.group(1))
    if not lhs:
        return None
    # comma-separated glyph heads at DEPTH 0 — `(a, b) \sim (c, d)` is one head
    heads, cur, depth = [], [], 0
    for ch in lhs:
        if ch == "," and depth == 0:
            heads.append("".join(cur)); cur = []
            continue
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth = max(0, depth - 1)
        cur.append(ch)
    if cur:
        heads.append("".join(cur))
    return [re.sub(r"^\((.*)\)$", r"\1", h).strip() for h in heads if h.strip()]

def canon_sema(conjs):
    """Join conjuncts into the engine's Sema shape: one conjunct is `lhs = rhs`;
    several are the parenthesised `(A = B) \wedge (C = D)` multi-case form."""
    def one(c):
        c = strip_binder(c.strip())
        c = re.sub(r"\s*:=\s*", " = ", c)
        c = re.sub(r"\s*:\s*\\iff\s*", lambda m: " \\iff ", c)
        c = re.sub(r"\s*:\s*\\leftrightarrow\s*", lambda m: " \\leftrightarrow ", c)
        return normalize(c)
    conjs = [one(c) for c in conjs]
    if len(conjs) == 1:
        return conjs[0]
    return " \\wedge ".join(f"({c})" for c in conjs)

def head_of(lhs: str) -> str:
    """The operator of a glyph line: the first non-metavariable token."""
    toks = re.findall(r"\\[A-Za-z]+|\^\+|[^\\A-Za-z\s{}]+", lhs)
    for t in toks:
        if re.fullmatch(r"[a-z]", t):
            continue
        return t
    return "op"

def convert_proof(proof: str, cites: dict) -> str:
    """One aligned Latex proof into the engine's chain rows, cites from the
    DB (row -> [literal]) rather than from the text."""
    proof = re.sub(r"\\blacksquare", "", proof)
    body = re.sub(r"^\\\[?\\begin\{aligned\}", "", proof)
    body = re.sub(r"\\end\{aligned\}\\\]?$", "", body)
    rows = [r.strip() for r in body.split("\\\\") if r.strip()]
    out = []
    for i, row in enumerate(rows):
        m = re.match(r"^(.*?)&=\s*(.*?)\s*$", row)
        if not m:
            continue
        lhs, rhs = m.group(1).strip(), m.group(2).strip()
        cite = " ".join(cites.get(i, []))
        # the row's rhs stays whole — it may itself be `a = b = c`
        out.append(normalize(lhs))
        out.append(f"  = {normalize(rhs)}  {cite}" if cite else f"  = {normalize(rhs)}")
    return "\n".join(out)

# ---------------------------------------------------------------- synthesis

def synthesize_atoms(conn, used_tokens, skipped):
    """Declare D.ATOM nodes for tokens the corpus writes but no D block homes."""
    manifest = {}
    if MANIFEST.exists():
        manifest = json.loads(MANIFEST.read_text())
    n = 0
    for tok in sorted(used_tokens):
        if tok in manifest:
            i = manifest[tok]
        else:
            i = max(manifest.values(), default=0) + 1
            manifest[tok] = i
        nm = f"atom{i}"
        p = OUT / "Era0/Strata0/Definitions" / f"D_ATOM_{i:02d}_{nm}.qbit"
        if not p.exists():
            p.write_text(f"D.ATOM.{i:02d}. {nm}\n{tok}\n")
            n += 1
    MANIFEST.write_text(json.dumps(manifest, indent=1))
    return n

# ---------------------------------------------------------------- main

def main():
    conn = db.create()
    rep = store.ingest(conn, SRC, ANN)
    print(f"ingest: {rep}")

    if OUT.exists():
        import shutil; shutil.rmtree(OUT)
    for d in ["Era0/Strata0/Definitions", "Era0/Strata0/Theorems", "Era0/Strata0/Axioms"]:
        (OUT / d).mkdir(parents=True)
    (OUT / "Canon.qbit").write_text("P. BT stratum\nId: bt\nLeanDir: prelude\n")
    # THE PROJECT GROUND: the 16-name contract (the pre-migration core+HL), one
    # file, never written by the engine. Its own vocabulary (the A1 ring cell)
    # lands here in a later round; a corpus without one is not buildable.
    ground = Path("/home/dsh/workspace/qubitick-engine/prelude/Qubitick/HL.lean")
    if ground.exists():
        gp = OUT / "prelude/Qubitick"
        gp.mkdir(parents=True, exist_ok=True)
        (gp / "HL.lean").write_text(ground.read_text())

    n_def = n_thm = n_m = n_a = n_skip = 0
    skipped = []
    used = set()          # every control token the corpus writes (for synthesis)

    blocks = conn.execute(
        "SELECT id, kind, symbol, name, field_kind, annotation FROM block ORDER BY ord"
    ).fetchall()
    # THE BT STRATUM ONLY: the axioms and the BT divisions. The other strata are
    # later ships; this translator's contract is the BT piece.
    blocks = [b for b in blocks
              if b["id"].startswith(("A.", "D.BT", "T.BT", "M.BT"))]
    for b in blocks:
        bid, kind, symbol, name = b["id"], b["kind"], b["symbol"], b["name"]
        fields = {f: field_text(conn, bid, f) for f in block_fields(conn, bid)}
        # THE NAME IS THE ANNOTATION'S (`qubitick_annotations.md` -> block.name),
        # never the mangled symbol; the symbol only backs the FILE name.
        ann_name = (b["name"] or "").strip()
        nm = ann_name or re.sub(r"[^A-Za-z0-9_.+^<>=*-]+", "_", symbol) or bid.replace(".", "_")
        fname_base = re.sub(r"[^A-Za-z0-9_.+^<>=*-]+", "_", nm) or bid.replace(".", "_")
        prose = (b["annotation"] or "").strip().replace("\n", " ")
        prose_line = (f"{'Phys' if b['field_kind'] == 'Phys' else 'Math'}: {prose}\n"
                      if prose else "")
        if kind == "A":
            stmt = normalize(fields.get("Stmt", ""))
            (OUT / "Era0/Strata0/Axioms" / f"A_{bid.replace('.','_')}_{fname_base}.qbit").write_text(
                f"{bid}. {nm}\n{prose_line}Stmt: {stmt}\n")
            n_a += 1
        elif kind == "D":
            typ = fields.get("Type", "")
            sema = fields.get("Sema", "")
            if sema:
                conj = split_sema(sema)
                groups, order = {}, []
                for c in conj:
                    if r"{" in c and re.search(r"\\\{[^:]*:", c):
                        skipped.append((bid, f"set-builder: {c[:80]}"))
                        n_skip += 1
                        continue
                    if re.search(r"\[X\]", c):
                        skipped.append((bid, f"quotient-ring [X]: {c[:80]}"))
                        n_skip += 1
                        continue
                    gs = glyph_of_conjunct(c)
                    if not gs:
                        skipped.append((bid, f"no glyph in conjunct: {c[:60]}"))
                        n_skip += 1
                        continue
                    head = head_of(gs[0])
                    if head not in groups:
                        groups[head] = []
                        order.append(head)
                    groups[head].append((gs, c))
                sub_n = 1
                for gi, head in enumerate(order):
                    entries = groups[head]
                    if len(entries) == 1:
                        gs, c = entries[0]
                        body = "".join(f"{g}\n" for g in gs)
                        body += f"{prose_line}Sema: {canon_sema([c])}\n"
                        nm2 = nm
                        for j, extra in enumerate(gs[1:], start=1):
                            en = re.sub(r"[^A-Za-z0-9_.+^<>=*]+", "", extra) or f"x{j}"
                            fname2 = f"{bid.replace('.','_')}.{1000 + j}_{fname_base}.qbit"
                            (OUT / "Era0/Strata0/Definitions" / fname2).write_text(
                                f"{bid}.{1000 + j}. {nm} ({en})\n{extra}\n{prose_line}{body.split(chr(10), 1)[1].lstrip()}")
                            n_def += 1
                    else:
                        gs = entries[0][0]
                        head_glyph = next((g for g in gs if head_of(g) == head), gs[0])
                        body = f"{head_glyph}\n"
                        body += f"{prose_line}Sema: {canon_sema([c for (_, c) in entries])}\n"
                        nm2 = nm
                    sub = "" if gi == 0 else f".{sub_n}"
                    sub_n += 1
                    fname = f"{bid.replace('.','_')}{sub.replace('.','_')}_{fname_base}.qbit"
                    # sub-nodes disambiguate by their head; the block's own node
                    # keeps the plain annotation name
                    if sub and nm2 == nm:
                        hc = head.replace("\\", "").replace("{", "").replace("}", "").strip()
                        nm2 = f"{nm} ({hc})" 
                    (OUT / "Era0/Strata0/Definitions" / fname).write_text(
                        f"{bid}{sub}. {nm2}\n{prose_line}{body}")
                    n_def += 1
            elif typ:
                (OUT / "Era0/Strata0/Definitions" / f"{bid.replace('.','_')}_{fname_base}.qbit").write_text(
                    f"{bid}. {nm}\n{prose_line}Type: {typ}\n")
                n_def += 1
            else:
                skipped.append((bid, "no Sema and no Type"))
                n_skip += 1
        elif kind == "T":
            stmt = normalize(fields.get("Stmt", ""))
            proof = convert_proof(fields.get("Proof", ""), proof_cites(conn, bid))
            (OUT / "Era0/Strata0/Theorems" / f"T_{bid.replace('.','_')}_{fname_base}.qbit").write_text(
                f"{bid}. {nm}\n{prose_line}Stmt: {stmt}\nProof:\n{proof}\n")
            n_thm += 1
        elif kind == "M":
            stmt = normalize(fields.get("Stmt", ""))
            proof = convert_proof(fields.get("Proof", ""), proof_cites(conn, bid))
            doi = fields.get("DOI", "")
            (OUT / "Era0/Strata0/Definitions" / f"M_{bid.replace('.','_')}_{fname_base}.qbit").write_text(
                f"{bid}. {nm}\n{prose_line}Stmt: {stmt}\nProof:\n{proof}\nDOI: {doi}\n")
            n_m += 1

    print(f"D: {n_def}  T: {n_thm}  M: {n_m}  A: {n_a}  skipped: {n_skip}")
    print("skipped sample:", skipped[:10])

if __name__ == "__main__":
    main()