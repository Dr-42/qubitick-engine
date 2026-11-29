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
              sub-numbered (`D.BT.0.5.2` ...). A head with a SINGLE conjunct
              keeps its `Sema:`; a head with SEVERAL conjuncts (a recursive or
              multi-case definition) is declared with `Type: R.<field>`
              instead — the engine cannot render a multi-case body as a Lean
              term, and its own failure message says to bind the glyph with
              `Type:` (measured: `a + \tau_0 = a \wedge a + {}^+b = ...` ->
              "cannot be rendered as a Lean term. Bind the glyph with
              `Type:`"). Conjuncts the engine's grammar cannot hold (matrix
              environments, set-braces, bra-kets, tuple pairs) are skipped
              with a reason; a node whose conjuncts all fail still declares
              its glyph via `Type:`.
  T block  -> Theorems/T_<id>.qbit, chain-proof rows, cites from the DB rows.
  M block  -> Definitions/M_<id>.qbit, `Stmt:` + `DOI:`, and `Proof:` only
              when the DB carries one (all 18 BT M blocks do; an M with a
              proof is a derived premise — the engine reads it as a theorem).

The glyphs the corpus writes but no D node declares (the A-block vocabulary
and every other primitive) are synthesized as `D.ATOM.<n>` nodes with a
`Type: R.<field>` line — a bare glyph line declares nothing (the coverage
check's own hint: "add a D node whose glyph line is X, with a `Type:` or
`Sema:`"). The corpus's own ground carries the matching vocabulary: the
16-name contract plus `class ISA` whose fields are the Type:-homed glyphs
(typed `{α : Sort u} → ...` by their shape so carries like `\mathfrak{E}` and
`\tau` both unify), plus one empty chain class per A block (the corpus's
laws as `ax_<k>` fields land in a later round; an empty `class Realm extends
ISA where` is what the emitter's `section variable [R : <class>]` needs —
measured: without the class, every module fails `Unknown identifier`).
"""

import json, re, sys
from pathlib import Path

sys.path.insert(0, "/home/dsh/genspace/qubitick_db")
from qcorpus import db, store          # noqa: E402  (their code, read-only)

SRC = "/home/dsh/genspace/qubitick_db/data/corpus/qubitick_source.md"
ANN = "/home/dsh/genspace/qubitick_db/data/corpus/qubitick_annotations.md"
OUT = Path("/tmp/bt_corpus")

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
        lit = r["literal"]
        # THE ENGINE'S CITE SPELLINGS (crates/build/src/cites.rs): an axiom's
        # statement is `[A4.2]` (no dot after the A, line = statement), and an
        # M block WITH a proof is a theorem, cited `[T.BT.3.1]` — the generator's
        # `A.1` / `T.M.BT.3.1` / `M.BT.3.1` spellings resolve to nothing.
        lit = re.sub(r"^A\.(\d+)$", r"A\1.1", lit)
        lit = re.sub(r"^(?:T\.)?M\.(BT\.[0-9]+\.[0-9]+)$", r"T.\1", lit)
        out.setdefault(r["row"], []).append(lit)
    return out

def strip_binder(tex: str) -> str:
    """Cut a leading `\forall ... : sort,` rewritten form (cut at its colon,
    then its bounded sort), and an untyped `\forall ... :` form (cut at the
    first colon ONLY — a lazy `.*?` here spans a set-builder to its first
    comma and eats the first conjuncts, measured on D.BT.0.7)."""
    if not re.match(r"^\\(?:forall|exists!?)\b", tex):
        return tex
    tex = re.sub(r"^\\(?:forall|exists!?)\b[^:]*:", "", tex, count=1)
    tex = re.sub(r"^\s*[^,]{0,60},\s*", "", tex, count=1)
    return tex

# ---------------------------------------------------------------- normalization

SIZING = re.compile(r"\\(?:bigl|bigr|Bigl|Bigr|biggl|biggr|Biggl|Biggr|left|right|Big|big)\b")
SPACE = re.compile(r"\\(?:;|,|!|:)\b|\\quad\b|\\qquad\b")
TEXT = re.compile(r"\\text\{([^{}]*)\}")

def rewrite_langle(tex: str) -> str:
    """The corpus's angle brackets become the engine's: `\langle a, b, c \rangle`
    is a TUPLE, which the engine reads as `(a, b, c)` (the parenthesized vector);
    `\langle X \rangle_{op}` is the op-CLOSURE, which becomes the modded opener
    APPLIED: `\langle_{op}(X)` (a declared-glyph application, parseable today;
    measured: A.1's `\mathfrak{E}_{<\omega} := \langle \mathbb{E} \rangle_{\Delta}`
    and A.3's `\langle \tau, \tau_0, ^+ \rangle` held their whole statements)."""
    out = []
    i = 0
    while True:
        p = tex.find("\\langle", i)
        if p < 0:
            out.append(tex[i:])
            break
        q = tex.find("\\rangle", p + 7)
        # a BRA-KET (`\\langle x | y \\rangle`) or a LONE bra (`\\langle x |`)
        # is quantum notation, not a tuple — any `|` before the closing
        # `\\rangle` (or no closing at all) leaves the text untouched
        if q < 0 or "|" in tex[p + 7:q]:
            out.append(tex[i:])
            break
        out.append(tex[i:p])
        inner = tex[p + 7:q].strip()
        after = tex[q + 7:]
        m = re.match(r"_(?:\{([^{}]*)\}|([A-Za-z0-9]+))", after)
        if m:
            sub = m.group(1) or m.group(2)
            out.append(f"\\langle_{{{sub}}}({inner})")
            i = q + 7 + m.end()
        else:
            out.append(f"({inner})")
            i = q + 7
    return "".join(out)

def conn_role(op: str) -> str:
    """The `Role: connective` a conjunctive glyph needs: a `\wedge`/`\vee`/
    `\implies` homed by a Sema D-block has no atom to carry the role, and a
    statement-level `X = Y \wedge Z` then folded the whole chain into the
    equality's rhs (role-infix `\wedge` at level 0), burying the `:=` in
    `\mathfrak{E}_{<\omega} := \langle_{\Delta}(\mathbb{E}) \wedge ...` (A.1's
    every leaf was one giant equation)."""
    return "Role: connective\n" if op in CONNECTIVE else ""

def rewrite_typed(tex: str) -> str:
    """A statement-level TYPE ANNOTATION (`\pi : \mathbb{E} \to (\mathbb{V} \times
    \mathbb{V}) \setminus \Delta_{\mathbb{V}}`, A.1; `\mathcal{R} : \tau \to
    \mathfrak{E}_{<\omega}`, A.3) becomes a MEMBERSHIP: `\pi \in (\mathbb{E} \to ...)`.
    The engine parses no bare colon outside a binder, and the annotation's content
    is a claim that the symbol lives in the function space — which is what the
    membership states. A colon that is a BINDER's (`\forall a b : \mathfrak{E},`,
    `\exists! \mu_\star : \mathcal{B}(G)`), a SET BUILDER's (`\{ \mathfrak{u}_e : e
    \in \mathbb{E}_{\mathfrak{L}} \}`), or a `[`-bodied `\forall P \subseteq \tau : [`
    is the corpus's own syntax and stays: a quantifier's tail, a `{` before the
    symbol, or a `[`/`,`/`;` right after the colon protects it."""
    out = []
    i = 0
    left_pat = re.compile(r"(\\[A-Za-z]+(?:\{[^{}]*\})?(?:[_^](?:[^{}\\s]|\\[A-Za-z]+|\{[^{}]*\}))*)")
    while True:
        m = left_pat.search(tex, i)
        if not m:
            out.append(tex[i:])
            break
        sym = m.group(1)
        j = m.end()
        if not tex[j:j+1].isspace():
            out.append(tex[i:j])
            i = j
            continue
        k = j
        while k < len(tex) and tex[k] == " ":
            k += 1
        if tex[k:k+1] != ":" or tex[k+1:k+2] == "=":
            # `:=` is the DEFINING relation (D.BT.0.5's `\tau_+ := \tau \setminus
            # \{\tau_0\}`), not a type annotation — its colon belongs to the `=`.
            out.append(tex[i:k])
            i = k
            continue
        after = k + 1
        while after < len(tex) and tex[after] == " ":
            after += 1
        if tex[after:after+1] in "[,;":
            out.append(tex[i:after])
            i = after
            continue
        pre = tex[:m.start()]
        if (pre.rfind("{") > pre.rfind("}")
                or re.search(r"(?:\\forall|\\exists!?)(?:\s+\S+){0,2}(?:\s+\\in)?\s*$", pre)):
            out.append(tex[i:after])
            i = after
            continue
        # the annotation's extent: to the next top-level `,`/`;`/`]` or `\wedge`/`\implies`
        depth = 0
        end = after
        while end < len(tex):
            c = tex[end]
            if c == "\\":
                nxt = re.match(r"\\([A-Za-z]+)", tex[end:])
                word = nxt.group(1) if nxt else ""
                if depth == 0 and word in ("wedge", "implies", "iff"):
                    break
                end += 1 + len(word)
                continue
            if c in "([{":
                depth += 1
            elif c in ")]}":
                if depth == 0:
                    break
                depth -= 1
            elif depth == 0 and c in ",;":
                break
            end += 1
        out.append(tex[i:m.start()])
        out.append(sym + " \\in (")
        out.append(tex[after:end].rstrip())
        out.append(")")
        i = end
    return "".join(out)


def rename_primes(tex: str) -> str:
    """`e'` binds a NEW variable, but the lexer has no `'`. Rename each prime
    stream to the stem plus `_p` (collision-checked per text): `e'` -> `e_p`,
    `s_1'` -> `s_1_p`, `G_1'` -> `g_1_p` (a lower-case var; a capital would read
    as a modded GLYPH — measured: A.1's `\forall e e' : \mathbb{E}` and
    T.BT.1.4's `(G_1', s_1')` held their statements)."""
    seen = {}
    def repl(m):
        base = m.group(1)
        if base not in seen:
            cand = base + "_p"
            if cand[0].isupper():
                cand = base.lower() + "_p"
            k = 2
            while cand in tex or cand in seen.values():
                cand = (base.lower() if base[0].isupper() else base) + f"_p{k}"
                k += 1
            seen[base] = cand
        return seen[base]
    return re.sub(
        r"([A-Za-z](?:_\{[^{}]*\}|_[A-Za-z0-9]+|\^\{[^{}]*\}|\^[A-Za-z0-9])*)'",
        repl, tex)


def rewrite_in_binders(tex: str) -> str:
    """The corpus types its binders with `\in` (`\forall t,s \in \tau :`),
    the engine's format with `:` (`\forall t,s : \tau,`). Rewrite the binder
    separator; membership `\in` inside bodies is untouched.

    A SCANNER, not a regex: a lazy sort class that may span whitespace
    (`\forall p,q \in \mathcal{Q}^2 \setminus \Delta_{\mathcal{Q}} :`,
    T_BT_3_1) previously stopped at `\s`, so spaced sorts never bound, and
    allowing spaces back made the lazy varlist/sort pair backtrack
    exponentially on a colon-less tail (measured: A.4's statement hung).
    Scanning is linear: parse the comma list, require `\in`, then take the
    sort up to the FIRST `:` at bracket depth 0 — a set-builder or braced
    sort's own inner `:` sits at depth ≥ 1 and is skipped — or up to a
    depth-0 `,` that starts a new binder (`\forall x \in \mathfrak{E}_{<\omega},
    \forall t \in \tau :`, A.4's statement, has no colon after the first sort)."""
    # a parenthesised var list (`\forall (p,q) \in ...`) is a list, not a tuple
    tex = re.sub(r"(\\forall|\\exists!?)\s+\(([A-Za-z][A-Za-z,]*?)\)\s+\\in\s+",
                 r"\1 \2 \\in ", tex)
    out = []
    i = 0
    n = len(tex)
    KEY = re.compile(r"\\(?:forall|exists!?)")
    VAR = re.compile(r"(?:\\[A-Za-z]+(?:\{[^{}]*\})?|[A-Za-z])(?:[_^](?:[^{}\s]|\\[A-Za-z]+|\{[^{}]*\})|[A-Za-z0-9_'])*")
    while i < n:
        m = KEY.search(tex, i)
        if not m:
            out.append(tex[i:])
            break
        out.append(tex[i:m.start()])
        # the var list: one or more comma-separated vars
        k = m.end()
        vs = []
        while True:
            while k < n and tex[k] == " ":
                k += 1
            vm = VAR.match(tex, k)
            if not vm:
                break
            vs.append(vm.group(0))
            k = vm.end()
            cut = tex.find("\\in", k)
            nxt = re.match(r"\s*,", tex[k:cut][:32])
            if nxt is None:
                break
            k += nxt.end()
        while k < n and tex[k] == " ":
            k += 1
        if not vs or not tex.startswith("\\in", k):
            out.append(tex[m.start():m.end()])
            i = m.end()
            continue
        k += len("\\in")
        while k < n and tex[k] == " ":
            k += 1
        # the sort: to the first `:` at depth 0 (or a `, \forall`/`, \exists`)
        depth = 0
        j = k
        while j < n:
            c = tex[j]
            if c in "([{":
                depth += 1
            elif c in ")]}":
                depth = max(0, depth - 1)
            elif c == ":" and depth == 0:
                break
            elif c == "," and depth == 0:
                nxt = re.match(r"\s*\\(?:forall|exists!?)\b", tex[j + 1:j + 16])
                if nxt:
                    break
            j += 1
        if j >= n:
            out.append(tex[m.start():m.end()])
            i = m.end()
            continue
        sort = tex[k:j]
        out.append(f"{m.group(0)} {' '.join(vs)} : {sort},")
        i = j + 1
    tex = "".join(out)
    # The engine reads a binder's var list SPACE-separated (`\forall a b : S,`);
    # a `\forall a,b : S,` (or `\forall t, s \in \tau :` rewritten above) would
    # stop the binder at the first var (measured: T.T.BT.0.2's statement).
    def _space_vars(m):
        vars_ = re.sub(r"\s*,\s*", " ", m.group(3))
        return f"{m.group(1)} {m.group(2)}{vars_} : "
    tex = re.sub(r"((?:\\forall|\\exists!?))\s+([A-Za-z][A-Za-z0-9_']*)((?:\s*,\s*[A-Za-z][A-Za-z0-9_']*)+)\s*:\s*",
                 _space_vars, tex)
    # A `\forall P \subseteq \tau : BODY` binder becomes a membership claim:
    # `\forall P : \mathfrak{E}, P \subseteq \tau \implies BODY` — the engine
    # binds only `:<sort>,` shapes, and the subset constraint is the claim itself
    # (measured: A.3's induction axiom held its whole statement).
    def _subset(m):
        q = m.group(1)
        v = m.group(2)
        sort = m.group(3).strip()
        return f"{q} {v} : \\mathfrak{{E}}, {v} \\subseteq {sort} \\implies"
    tex = re.sub(r"(\\forall|\\exists!?)\s+([A-Za-z])\s+\\subseteq\s+(\\[A-Za-z]+(?:\{[^{}]*\})?|[A-Za-z0-9]+)\s*:\s*",
                 _subset, tex)
    return tex

def normalize(tex: str) -> str:
    """Strip LaTeX scaffolding that carries no mathematical content."""
    # THE CORPUS'S GROUP BRACKETS ARE PARENS: `\Bigl[ ... \Bigr]` (A.1's law
    # block, T.BT.1.3's statement) is grouping, but the engine's `[` is an
    # ARGUMENT list (`SYMBOL [a, b]`) — a `[ ( \forall ...` after a comma read
    # as an argument list and refused ("expected ',' or ')' in argument list").
    # Convert the bracket GROUP to a paren group FIRST, so SIZING below strips
    # the \Bigl/\Bigr and a plain `( ... )` remains. Commutators `[S, T]` and
    # intervals `[0, 1]` are NOT groups and stay (handled below).
    tex = tex.replace(r"\Bigl[", r"\Bigl(").replace(r"\Bigr]", r"\Bigr)")
    tex = tex.replace(r"\bigl[", r"\bigl(").replace(r"\bigr]", r"\bigr)")
    # The corpus's unique-exists binder is `\exists!\, x \in S :` with a thin
    # space; `SPACE`'s `\,` alternative needs a word boundary after the comma
    # and MISSES it here (a space follows). Stripped FIRST so every later rule
    # sees `\exists! ` — rewrite_typed's binder guard reads `\exists` + var +
    # `\in` at the pre-end, and a `\exists!\,` pre does not match, turning the
    # `:` into a TYPE ANNOTATION (measured: T_BT_0_2's `\exists! t_x \in \tau
    # \in (\|x\| = t_x)`).
    tex = tex.replace(r"\exists!\,", r"\exists! ")
    tex = SIZING.sub("", tex)
    tex = TEXT.sub(r"\1", tex)
    # THIN-SPACE PRODUCTS the generator writes with `\,`: `s_1(e)\,\partial e` and
    # `d\mu_\star \, d\mu_\star` are multiplications — a `\cdot` keeps the row in
    # the engine's grammar (no juxtaposition).
    tex = re.sub(r"(?<=[a-z)\]])\s*\\,\s*(?=\\|[a-z]|\d)", lambda m: " \\cdot ", tex)
    tex = SPACE.sub(" ", tex)
    tex = re.sub(r"\\tfrac|\\dfrac", r"\\frac", tex)
    # A BRACKET SORT IS A MOD: `\mathbb{C}[X]` (M.BT.2.2, T.BT.2.3) and
    # `\mathbb{R}[X]`, `\mathbb{Q}[\mathbb{V}]` (T.BT.1.3's statement) — the
    # engine's `SYMBOL [arg]` is an ARGUMENT list, and a bracket after a symbol
    # refused ("expected ',' or ')' in argument list"). The polynomial ring
    # reads as the modded glyph `\mathbb{C}_{X}`: one declared symbol, the same
    # content the corpus names.
    tex = re.sub(r"(\\[A-Za-z]+\{[A-Za-z]+\})\[([A-Za-z\\{}]+)\]", r"\1_{\2}", tex)
    # a unary `+1` (`(\mathbb{N}, 0, +1, \le)`, `\sigma(0) = +1`) reads to
    # the engine as `+` applied to `1` — the number stands for itself
    tex = re.sub("([,(={ ])" + chr(92) + "+(" + chr(92) + "d)",
                 lambda m: m.group(1) + m.group(2), tex)
    tex = tex.replace("{}^+", "^+")           # the tick: `{}^+t` -> `^+t` (the engine's lexer has no empty braces)
    tex = re.sub(r"(\\(?:big(?:vee|cup|cap|wedge|sqcup|uplus)|sum|prod|iint|int|oint))_\{([A-Za-z][A-Za-z0-9_']*)\s+\\in\s+([^{}]*?)\s*\}",
                 r"\1_{\2 : \3}", tex)   # `\bigvee_{t \in \tau}` -> `\bigvee_{t : \tau}`
    tex = re.sub(r"(\\(?:partial)(?:_[A-Za-z0-9_{}\\]*)?)\s+([A-Za-z][A-Za-z0-9_]*)(?=\s*(?:=|\\wedge|\\implies|\\sim|\\))",
                 r"\1(\2)", tex)             # `\partial_{s_1} G_1` -> `\partial_{s_1}(G_1)`
    tex = rewrite_langle(tex)                 # `\langle a, b \rangle` tuples + `\langle X \rangle_\Delta` closures
    # A COMMUTATOR IS A CORPUS OPERATION, NOT AN ARGUMENT LIST: `[S, T] = 0`
    # (T.BT.3.3), `[T, U] = 0` (M.BT.3.3), `[M, U \otimes U] = 0` (T.BT.3.5) —
    # the engine reads a LEADING `[` as a bracket expression whose existence the
    # corpus never declares. A letter-led bracket pair applies the declared
    # `\comm` glyph; a DIGIT-led bracket (`[0, 1]` — the unit interval in
    # `p_{\mathcal V}(\rho) \in [0,1]`) is not a commutator and stays.
    tex = re.sub(r"\[([A-Za-z\\][^\[\]]*),([^\[\]]+)\]", r"\\comm(\1, \2)", tex)
    # THE UNIQUE-SUP CLAIM: `\exists!\, \sup S \in \mathbb{R}` (T.BT.2.2) means
    # "the unique s in ℝ equal to sup(S)" — the engine's `\exists!` binds a
    # single var to a sort, so the claim becomes the var-bound equality.
    tex = re.sub(r"\\exists!\s+\\sup\s+([A-Za-z][A-Za-z0-9_']*)\s+\\in\s+((?:\\[A-Za-z]+\{[^{}]*\}|[A-Za-z0-9_]+))(?=\s*[)\]])",
                 lambda m: f"\\exists! s : {m.group(2)}, s = \\sup({m.group(1)})", tex)
    # THE UNIQUE-EQUAL FORM: `\exists!\, \mu_\star = \mu_{\mathrm H}(\mathrm{SU}(2))`
    # (T.BT.3.4) writes the defining equality where the engine needs a bound
    # sort — the corpus's universal carrier 𝔈 stands in, the equality stays.
    tex = re.sub(r"\\exists!\s+((?:\\[A-Za-z]+(?:\{[^{}]*\})?|[A-Za-z])(?:[_^](?:[^{}\s]|\\[A-Za-z]+|\{[^{}]*\})|[A-Za-z0-9_'])*)\s+=\s+",
                 r"\\exists! \1 : \\mathfrak{E}, \1 = ", tex)
    # A SET-EQUAL BINDER: `\forall V_0 = \{a,b,c,d,e,f\} \subseteq \mathbb{V} :
    #` (T.BT.1.3) binds a name to a set literal — the engine binds `X : sort,`,
    # so the equality and the subset become the claim (`\forall X : 𝔈, set ⊆ V
    # \wedge X = set \implies`). Runs on the RAW literal (before the set-wrap).
    tex = re.sub(r"(\\forall|\\exists!?)\s+([A-Za-z][A-Za-z0-9_']*)\s+=\s+(\\\{[^{}]*\\\})\s+\\subseteq\s+(\S+?)\s*:\s*",
                 r"\1 \2 : \\mathfrak{E}, \3 \\subseteq \4 \\wedge \2 = \3 \\implies ", tex)
    # SETS AS ONE CORPUS OBJECT: the engine's `\{ ... \}` is a Set literal whose
    # Lean render `{a, b}` only types under `Set α` — the corpus's sets sit in
    # the carrier instead (`V_0 = \{a,..,f\}`, `\mathcal{E}_{st} := \{ X : ... \}`).
    # A set LITERAL becomes `\mathtt{set}(( e_1, ..., e_n ))` (one vector arg),
    # a set BUILDER `\{ X : P \}` becomes `\mathtt{set}( X \wedge P )` (the colon
    # is the builder's separator) — a declared glyph the corpus homes, structure
    # preserved.
    def _rewrite_sets(tex):
        out = []
        i = 0
        while True:
            p = tex.find("\\{", i)
            if p < 0:
                out.append(tex[i:])
                break
            depth = 1
            j = p + 2
            close = None
            while j < len(tex) and depth:
                if tex.startswith("\\{", j):
                    depth += 1
                    j += 2
                elif tex.startswith("\\}", j):
                    close = j
                    depth -= 1
                    j += 2
                elif tex[j] == "{":
                    depth += 1
                    j += 1
                elif tex[j] == "}":
                    close = j
                    depth -= 1
                    j += 1
                else:
                    j += 1
            if depth != 0:
                out.append(tex[i:])
                break
            inner = tex[p + 2:close]
            col = inner.find(":")
            out.append(tex[i:p])
            if col >= 0:
                out.append("\\mathtt{set}(" + inner[:col].strip()
                           + " \\wedge " + inner[col + 1:].strip() + ")")
            else:
                out.append("\\mathtt{set}((" + inner.strip() + "))")
            i = j
        return "".join(out)
    tex = _rewrite_sets(tex)
    # A COMMA-ENDED BARE BINDER IS THE CORPUS'S SORT-ELLIPSIS: `\forall G,
    # \exists! ...` (M.BT.3.2) and `\forall V, \forall T : ...` (M.BT.3.3)
    # name their variable and move on; the engine needs `\forall X : 𝔈,`. The
    # lookahead keeps list-enders (`\forall x_1, \dots, x_n, \forall p_1 ...`)
    # whole: only a FIRST var immediately followed by `, \forall`/`\exists`
    # (or `!`-exists) is filled.
    tex = re.sub(r"(\\forall|\\exists!?)\s+([A-Za-z][A-Za-z0-9_']*)\s*,\s*(?=\\forall|\\exists!?)",
                 r"\1 \2 : \\mathfrak{E}, ", tex)
    tex = rewrite_typed(tex)                  # `\pi : \mathbb{E} \to (V \times V)` -> `\pi \in (\mathbb{E} \to ...)`
    tex = rename_primes(tex)                  # `e'`, `G_1'` — the lexer has no apostrophe prime
    tex = re.sub(r"\^\+([A-Za-z][A-Za-z0-9']*)", r"^+(\1)", tex)   # `^+t` -> `^+(t)` (a bare-arg tick lexes as a mod)
    tex = re.sub(r"(\\mathrm\{[A-Za-z]+\})\.(?=[A-Za-z0-9])", r"\1_", tex)  # `\mathrm{A}.k` -> `\mathrm{A}_k` (A.6's dropped-dot conjunct)
    tex = tex.replace(r"\vert{}", "|").replace(r"\Vert{}", r"\Vert")
    tex = tex.replace("iy", r"i \cdot y")     # the complex product `iy`
    # IMPLICIT PRODUCTS THE GENERATOR WRITES WITHOUT A SIGN: `p(c - b)` and
    # `(1 - p)(d - b)` and `(k+1) 2^k` are multiplications, and the engine's
    # grammar has no juxtaposition — the row would read as "not a proof row".
    tex = re.sub(r"\)\s*\(", lambda m: ") \\cdot (", tex)
    tex = re.sub(r"\)\s*(?=[0-9])", lambda m: ") \\cdot ", tex)
    tex = re.sub(r"(?<![A-Za-z_\\])([a-z])(?=\s*\()",
                 lambda m: m.group(1) + " \\cdot ", tex)
    # ADJACENT LETTERS ARE THE GENERATOR'S IMPLICIT PRODUCT: `\mu_\star(gA)`,
    # `\vartheta(AB)`, `T(XY)`, `UAU^\dagger` — one letter followed by a capital
    # is a multiplication (`g \cdot A`), and the engine has no juxtaposition.
    # Guards: not after `\`, `_`, `^`, a brace or another letter/digit (a
    # control word `\mathrm{SU}` or a modded `S_\Xi` is one token, not a
    # product — `{SU}` stayed split until the brace guard). Iterated
    # to a fixpoint so a CHAIN (`UAU` -> `U \cdot A \cdot U^\dagger`) splits
    # completely — a single pass leaves `A U` adjacent inside the product.
    for _ in range(4):
        nxt = re.sub(r"(?<![\\_^{}A-Za-z0-9])([A-Za-z])([A-Z])",
                     lambda m: m.group(1) + " \\cdot " + m.group(2), tex)
        if nxt == tex:
            break
        tex = nxt
    # SPACED PRODUCTS THE GENERATOR WRITES WITH A COMMAND HEAD: `T = \lambda
    # \mathrm{id}_V` (M.BT.3.3, T.BT.3.5), `U^\dagger \rho U` (T.BT.3.4) and
    # `\rho_\circ = c I_4` — the fold refuses a DECLARED symbol after a complete
    # operand (it needs an operator declaration), and a prefix glyph would
    # swallow the next declared symbol as its operand. The corpus's lambda-
    # scalar, rho-action and bare-scalar products read as `\cdot`.
    tex = re.sub(r"\\lambda ((?:\\mathrm\{id\})|I_[0-9]+)", r"\\lambda \\cdot \1", tex)
    tex = re.sub(r"\\rho (I_[0-9]+|[A-Z][A-Za-z0-9_']*)", r"\\rho \\cdot \1", tex)
    # THE CONJUGATE PRODUCT: `U^\dagger \rho U` (T.BT.3.4) is three factors;
    # the dagger symbol is a complete operand, so the rho needs its own
    # `\cdot` too (`U^\dagger \cdot \rho \cdot U`).
    tex = re.sub(r"\\dagger \\rho", r"\\dagger \\cdot \\rho", tex)
    # A MOD ON A PARENTHESIZED GROUP: `(U \otimes V)^\dagger` (T.BT.3.4) — the
    # engine attaches mods to a single symbol, not to a group; the dagger
    # becomes a prefix application `\dagger(...)`.
    tex = re.sub(r"\(([^(){}]+?)\)\^\\dagger", lambda m: f"\\dagger({m.group(1)})", tex)
    # THE CONJUGATE MOD ON A GROUP: `(e^{i\phi})^*` (T.BT.2.3, D.BT.2.4),
    # `(+1)^*` (D.BT.6.1) — the engine attaches mods to a single symbol, not
    # to a group; the star becomes the corpus's prefix conjugation `*(...)`
    # (the `* a` atom). The group may hold a braced mod (`e^{i\phi}`), so the
    # content scan is brace-balanced.
    tex = re.sub(r"\(((?:[^(){}]|\{[^{}]*\})+?)\)\^\*",
                 lambda m: "*(" + m.group(1) + ")", tex)
    # A FRACTION TIMES A SYMBOL: `\frac{1}{4} I_4` (T.BT.3.4) — the fold reads
    # a declared symbol after a complete operand as an operator.
    tex = re.sub(r"(\\frac\{[^{}]*\}\{[^{}]*\}) ([A-Za-z][A-Za-z0-9_']*)", r"\1 \\cdot \2", tex)
    # THE UNARY MINUS: `\eta^0 = -\eta^i` (T.BT.3.3) — the engine reads `-` as
    # a binary op or a negative literal; the ring's `0 - x` says the same.
    tex = re.sub(r"(=|\wedge |\( )\s*-\s*(?=\\[A-Za-z]|[A-Za-z(])", r"\1 0 - ", tex)
    tex = re.sub(r"(?<![\\_^A-Za-z0-9])([a-z]) (I_[0-9]+)", r"\1 \\cdot \2", tex)
    # THE SIZE-DELTA GLYPH: `\Delta|\mathfrak{L}|(G_1, G_2)` (T.BT.1.3) applies
    # the corpus's L-size delta to a graph pair; the collector between the
    # Delta and its args is not parseable as a head, so the glyph becomes the
    # modded `\Delta_{\mathfrak{L}}`, one declared symbol.
    tex = re.sub(r"\\Delta\|\\mathfrak\{L\}\|", lambda m: r"\Delta_{\mathfrak{L}}", tex)
    tex = rewrite_in_binders(tex)
    # A COMMA-CONJUNCTION AT THE BODY LEVEL: `\forall x,y \in \mathfrak{E}_{<\omega}
    # : x,y \subseteq \mathfrak{L} \implies ...` (T_BT_0_2's cardinality bound)
    # writes `x,y \subseteq L` for `x \subseteq L \wedge y \subseteq L`. The
    # engine's grammar has no comma inside a term — a comma joins BINDER vars,
    # which the binder rewrite just above has already spaced into `\forall x y
    # : S,` — so a comma that survives between two operands is the corpus's own
    # conjunction. Two guards keep the lists that are NOT conjunctions whole:
    # the match is skipped while the prefix still has an open `{` (a bigop
    # range `\sum_{x,y \in \Phi_0}`, a set character `\{\pi : \forall j, e_j
    # \prec r_j\}`), and the operand must be one simple token (`\dots`, `\{`
    # and `[`-forms don't match, so tuple lists stay put).
    def _comma_conj(m):
        pre = tex[:m.start()]
        if pre.count("{") != pre.count("}"):
            return m.group(0)
        return (f"({m.group(1)} {m.group(3)} {m.group(4)})"
                f" \\wedge ({m.group(2)} {m.group(3)} {m.group(4)})")
    tex = re.sub(
        r"([A-Za-z][A-Za-z0-9_']*)\s*,\s*([A-Za-z][A-Za-z0-9_']*)\s+"
        r"(\\subseteq|\\subset|\\in|\\le|\\ge|\\prec)\s+"
        r"(?!(?:\\dots|\\ldots|\\cdots)\b)"
        r"(\\[A-Za-z]+(?:\{[^{}]*\})?|[A-Za-z][A-Za-z0-9_']*)",
        _comma_conj, tex)
    # A RELATION CHAIN `a \ge b > c` is two claims (a \u2265 b AND b > c), and the
    # engine's grammar has no chain notation \u2014 a relation after a complete
    # operand reads as a fresh term start. The corpus writes chains as the
    # middle term's double claim (T_BT_2_2's `S_N(f-a) \ge \ln 2 > 0`,
    # T_BT_0_2's `w \ge 2 > 1`); split them into the conjunctive meaning, with
    # the middle term repeated, so the whole statement stays structural.
    tex = re.sub(
        r"((?:\\ge|\\le|<|>|=)\s+[^>,;:()]+?)\s+>\s+([^\\,;:()\s]+)",
        lambda m: f"{m.group(1)} \\wedge {m.group(1).split(None, 1)[1].rstrip()} > {m.group(2)}",
        tex,
    )
    return re.sub(r"\s+", " ", tex).strip()

def strip_outer_pair(tex: str) -> str:
    """Remove the first outer paren/bracket pair when its inner is a CLAUSE —
    the pair closes at the very end, or the inner carries a defining sign.
    A tuple-headed lhs like `(G_1, s_1) \sim_\partial (G_2, s_2)` must NOT lose
    its first pair, and a wrapper `(...all conjuncts...) \wedge tail` must."""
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
                inner = tex[1:i]
                if i == len(tex) - 1 or re.search(r":=|:\s*\\iff|\\iff|=",
                                                  inner):
                    return tex[1:i] + tex[i + 1:]
                return tex
    return tex

# ---------------------------------------------------------------- tokens

# A glyph token as the corpus writes it: a control word with its sub/superscript
# attachments (so `\infty_{\mathfrak{E}}` and `\sim_{\mathbb{Z}}` are ONE token)
# and — for font commands — its brace group (`\mathcal{F}` is ONE glyph). The
# tick `^+`, ASCII operators and single-char controls (`\|`) are tokens too.
FONTS = {"mathcal", "mathfrak", "mathbb", "mathrm", "mathbf", "mathsf",
         "mathtt", "mathit"}

def tokens_of(tex: str) -> list:
    out = []
    i = 0
    while i < len(tex):
        c = tex[i]
        if c == "\\":
            m = re.match(r"\\([A-Za-z]+|[^A-Za-z])", tex[i:])
            if not m:
                i += 1
                continue
            base = m.group(1)
            i += 1 + len(base)
            if base == "^" and i < len(tex) and tex[i] == "+":
                out.append("^+"); i += 1; continue
            tok = "\\" + base
            while True:
                if i < len(tex) and tex[i] in "_^":
                    j = i + 1
                    if j < len(tex) and tex[j] == "{":
                        depth = 1; k = j + 1
                        while k < len(tex) and depth:
                            if tex[k] == "{": depth += 1
                            elif tex[k] == "}": depth -= 1
                            k += 1
                        tok += tex[i:k]; i = k
                    elif j < len(tex) and tex[j] == "\\":
                        m2 = re.match(r"\\([A-Za-z]+|[^A-Za-z])", tex[j:])
                        if m2:
                            tok += tex[i:j + 1 + len(m2.group(1))]
                            i = j + 1 + len(m2.group(1))
                        else:
                            break
                    elif j < len(tex) and (tex[j].isalnum()):
                        tok += tex[i:j + 1]; i = j + 1
                    else:
                        break
                elif base.isalpha() and i < len(tex) and tex[i] == "{" and base in FONTS:
                    depth = 1; k = i + 1
                    while k < len(tex) and depth:
                        if tex[k] == "{": depth += 1
                        elif tex[k] == "}": depth -= 1
                        k += 1
                    tok += tex[i:k]; i = k
                else:
                    break
            out.append(tok)
        elif c == "^" and tex[i + 1:i + 2] == "+":
            out.append("^+"); i += 2; continue
        elif c in "+-*/<>|":
            out.append(c); i += 1
        elif c.isupper() or (c.islower() and i + 1 < len(tex) and tex[i + 1] in "_^"):
            # a LETTER-HEADED word glyph with mods: `S_\Xi`, `D_\tau`,
            # `p_{\mathcal{V}}` — the engine treats a capital as a glyph, and
            # a modded one as one token; the corpus writes these as variables,
            # so they must be declared (a lowercase letter with a CONTROL-WORD
            # mod is such a glyph: `p_{\mathcal V}`, while `s_1` stays a var)
            j = i + 1
            tok = c
            while j < len(tex) and tex[j] in "_^":
                k = j + 1
                if k < len(tex) and tex[k] == "{":
                    d = 1; k += 1
                    while k < len(tex) and d:
                        if tex[k] == "{": d += 1
                        elif tex[k] == "}": d -= 1
                        k += 1
                    tok += tex[j:k]; j = k
                elif k < len(tex) and tex[k] == "\\":
                    m3 = re.match(r"\\([A-Za-z]+|[^A-Za-z])", tex[k:])
                    if m3:
                        tok += tex[j:k + 1 + len(m3.group(1))]; j = k + 1 + len(m3.group(1))
                    else:
                        break
                elif k < len(tex) and tex[k].isalnum():
                    tok += tex[j:k + 1]; j = k + 1
                else:
                    break
            if tok != c and ("\\" in tok or c.isupper()):
                # a modded CAPITAL is a glyph token; a lowercase letter stays a
                # variable UNLESS its mod carries a control word (`p_{\mathcal V}`
                # is a glyph of the corpus, `s_1` a variable)
                out.append(tok)
            i = j
        else:
            i += 1
    return out

def head_of(lhs: str):
    """The operator token of a conjunct's lhs: the first non-metavariable token
    at DEPTH 0 (the `+` of `(x + i \cdot y)^*` sits at depth 1, the conjugate's
    `*` at depth 0), else the first overall. A `^`/`_` attachment (`V_{G_1}^\circ`,
    `D_\tau`) belongs to the previous token — its control word is a mod, not an
    operator — so attachments are skipped whole (measured: D.BT.1.7's
    `V_{G_1}^\circ \cap V_{G_2}^\circ = \emptyset` grouped under the SUPERSCRIPT
    `\circ` before this; D.BT.3.5's `C_{\mathfrak{q}}` under `\mathfrak`)."""
    depth = 0
    i = 0
    n = len(lhs)
    fallback = None
    letter = None
    while i < n:
        c = lhs[i]
        if c in "{([":
            depth += 1
            i += 1
            continue
        if c in "})]":
            depth = max(0, depth - 1)
            i += 1
            continue
        # a MOD attachment (`^\circ`, `_{G_1}`, `^{1+1}`, `^+` tick is NOT one)
        if c in "_^" and not (c == "^" and i + 1 < n and lhs[i + 1] == "+"):
            j = i + 1
            if j < n and lhs[j] == "{":
                d = 1; k = j + 1
                while k < n and d:
                    if lhs[k] == "{": d += 1
                    elif lhs[k] == "}": d -= 1
                    k += 1
                i = k
            else:
                m2 = re.match(r"\\([A-Za-z]+|[^A-Za-z])", lhs[j:]) if j < n and lhs[j] == "\\" else None
                i = j + (1 + len(m2.group(1)) if m2 else 1)
            continue
        m = None
        if c == "\\":
            m = re.match(r"\\([A-Za-z]+|[^A-Za-z])", lhs[i:])
        elif c in "+-*/<>|":
            m = re.match(r"[+\-*/<>|]", lhs[i:])
        if m:
            tok = m.group(0)
            if re.fullmatch(r"[a-z]", tok):
                i += len(tok)
                continue
            if depth == 0 and c == "\\" and tok[1:].isalpha():
                # a control word with ATTACHED mods (`\nu_{\mathcal R}(t)`,
                # `\partial_{s_1} G_1`) is ONE glyph token: return the whole,
                # not the bare control — the parser's `definition_symbol_id`
                # homes the modded form, and a bare head would shadow it
                # (measured: D.BT.0.7's `\nu_{\mathcal R}` node emitted a
                # bare `\nu` line; coverage then demanded bare `\nu` from a
                # node that homes `\nu_{\mathcal R}`).
                j = i + len(tok)
                if j < n and lhs[j] in "_^":
                    j0 = j
                    while j < n and lhs[j] in "_^":
                        k = j + 1
                        if k < n and lhs[k] == "{":
                            d = 1; k += 1
                            while k < n and d:
                                if lhs[k] == "{": d += 1
                                elif lhs[k] == "}": d -= 1
                                k += 1
                            j = k
                        else:
                            m2 = re.match(r"\\([A-Za-z]+|[^A-Za-z])", lhs[k:]) if k < n and lhs[k] == "\\" else None
                            j = k + (1 + len(m2.group(1)) if m2 else 1)
                    return lhs[i:j]
                return tok
            if depth == 0:
                return tok
            if fallback is None:
                fallback = tok
            i += len(tok)
            continue
        # a LETTER-HEADED glyph (`S_\Xi`, `C_{\mathfrak{q}}`, `G_1`) is itself
        # the head when it leads the lhs and no operator follows (measured:
        # D.BT.0.9's `S_\Xi(n)` used to land on the mod's `\Xi`/`op` and the
        # whole block vanished, dangling `[D.BT.0.9]`). Mods belong to the letter.
        if c.isupper() or (c.islower() and lhs[i + 1:i + 2] in "_^"):
            j = i + 1
            j0 = i
            while j < n and lhs[j] in "_^":
                k2 = j + 1
                if k2 < n and lhs[k2] == "{":
                    d = 1; k2 += 1
                    while k2 < n and d:
                        if lhs[k2] == "{": d += 1
                        elif lhs[k2] == "}": d -= 1
                        k2 += 1
                    j = k2
                else:
                    m3 = re.match(r"\\([A-Za-z]+|[^A-Za-z])", lhs[k2:]) if k2 < n and lhs[k2] == "\\" else None
                    j = k2 + (1 + len(m3.group(1)) if m3 else 1)
            tok = lhs[j0:j]
            if "\\" in tok or j > j0 + 1:
                if depth == 0 and letter is None:
                    letter = tok
                i = j
                continue
        i += 1
    return letter or fallback or "op"

def find_top_op(s: str, op: str) -> int:
    """Index of `op` at depth 0, or -1. Word tokens need non-word neighbours."""
    depth = 0
    i = 0
    while i < len(s):
        c = s[i]
        if c in "{([":
            depth += 1
        elif c in "})]":
            depth = max(0, depth - 1)
        if depth == 0 and s.startswith(op, i):
            before = s[i - 1] if i > 0 else ""
            after = s[i + len(op)] if i + len(op) < len(s) else ""
            if op[:1].isalpha() and (before.isalpha() or after.isalpha()):
                i += 1
                continue
            return i
        i += 1
    return -1

def shape_line(lhs: str, op: str) -> str:
    """The engine's glyph line for an operator: `a <op> b` infix, `<op> a`
    prefix, else the bare operator. Tuples and instance forms collapse to the
    shape (measured: a glyph line `t + \tau_0` declares nothing, `a + b` does)."""
    lhs = lhs.strip()
    p = find_top_op(lhs, op)
    if p < 0:
        return op
    pre, post = lhs[:p].strip(), lhs[p + len(op):].strip()
    if pre and post:
        return f"a {op} b"
    if not pre and post:
        return f"{op} a"
    if pre and not post:
        return f"a {op}"
    return op

def field_for(glyph: str, taken: set) -> str:
    """A Lean field name for a glyph token (`\infty_{\mathfrak{E}}` -> `infty_E`,
    `^+` -> `tick`, `+` -> `plus`). Unique per run."""
    g = glyph.strip()
    if g == "^+":
        base = "tick"
    elif g == "+":
        base = "plus"
    elif g == "-":
        base = "minus"
    elif g == "*":
        base = "star"
    elif g == "/":
        base = "div"
    else:
        base = g.lstrip("\\")
        # inner group of a subscript/superscript: `\infty_{\mathfrak{E}}` -> `E`
        for m in re.finditer(r"[_\^]\{([^{}]*)\}", g):
            inner = re.sub(r"\\[A-Za-z]+", "", m.group(1)).strip("{}")
            if inner:
                base += "_" + inner
        base = re.sub(r"[^A-Za-z0-9]+", "_", base).strip("_")
        if not base:
            base = "op"
    if base in RESERVED:
        base += "_"
    if base[:1].isdigit():
        base = "g_" + base
    while base in taken:
        base += "_"
    taken.add(base)
    return base

# Exempt: the format alphabet and structural macros — never glyphs of the corpus.
EXEMPT = {
    "=", ":=", "\\iff", "\\leftrightarrow", "\\to", "\\rightarrow",
    "\\longrightarrow", "\\Longrightarrow", "\\forall", "\\exists",
    "\\ulcorner", "\\urcorner", "\\frac", "\\quad", "\\qquad",
    "\\bigl", "\\bigr", "\\Bigl", "\\Bigr", "\\biggl", "\\biggr",
    "\\Biggl", "\\Biggr", "\\Big", "\\big", "\\left", "\\right",
    "\\text", "\\operatorname", "\\begin", "\\end", "\\hline", "\\label", "\\tag",
    "\\:", "\\,", "\\!", "\\;",
}
CONNECTIVE = {"\\wedge", "\\vee", "\\implies"}
# THE CORPUS'S RELATIONS, WRITTEN SPACED: `w \ge 2`, `x \in \Phi_0`,
# `\tau \hookrightarrow \mathbb{Z}`. The adjacency scan reads the spaces as
# BARE (`\ge` got no infix role, and a prefix glyph whose own votes won —
# `\mathbb{Z}`, `S`, `P` — then SWALLOWED the relation as its operand:
# measured `\mathbb{Z} \ge 1`, `S \ge 1`, `\deg P \ge 1` — "expected an
# expression"). An explicit `a tok b` line gives the relation its infix role
# and the parser its operator guard; the `a \le b`-shaped atoms are also what
# the emitter's `_fn`/base split expects of an arity-2 field.
RELATIONS = {
    r"\ge", r"\le", r"\in", r"\notin",
    r"\subseteq", r"\subset", r"\supseteq", r"\supset",
    r"\prec", r"\preceq", r"\succ", r"\succeq",
    r"\sim", r"\simeq", r"\cong", r"\equiv", r"\neq", r"\perp",
    r"\hookrightarrow", r"\approx", r"\propto",
    r"\sim_\partial", r"\sim_{\mathbb{Z}}", r"\sim_{\mathbb{Q}}",
    # the SPACED BINARY OPERATIONS: `U \otimes U` (T.BT.3.4/3.5),
    # `\vee^2 \oplus \wedge^2` (T.BT.3.3) — a prefix glyph's votes (a
    # mod-following use) otherwise swallow the op as its operand
    r"\otimes", r"\oplus", r"\sqcup", r"\uplus", r"\times", r"\odot",
    r"\ominus", r"\cdot",
}
RESERVED = {"end", "where", "class", "extends", "namespace", "section",
            "variable", "variables", "def", "abbrev", "inductive", "structure",
            "theorem", "axiom", "instance", "universe", "import", "by", "match",
            "in", "partial", "mutual", "noncomputable", "opaque", "open",
            "export", "include", "init", "notation", "infix", "prefix",
            "postfix", "local", "private", "protected", "deriving", "let",
            "fun", "with", "rec", "show", "have", "from", "open"}

# =====================================================================
# THE RING CELL — the corpus's irreducible minimum (conversion.md):
# the ring operations, the top, and the formations, all in the corpus's
# OWN ground. Everything else the corpus writes must be COMPOSED from
# these (a Sema), never raw-declared: a raw `Type:` field turns a
# constructed entity into an uninterpreted axiom, which is the whole
# reason the Sema/Type split exists.
# =====================================================================
PRIMITIVES = {
    r"\Delta", r"\cap", r"\emptyset", r"\mathcal{K}",
    r"\mathfrak{E}", r"\tau", r"\tau_0", r"^+",
}
PRIM_ARITY = {r"\Delta": 2, r"\cap": 2, r"\emptyset": 0, r"\mathcal{K}": 0,
              r"\mathfrak{E}": 0, r"\tau": 0, r"\tau_0": 0, r"^+": 1}

# The compiled forms conversion.md gives: each connective is a polynomial
# in (Δ, ∩, 𝒦); equality is Δ-nullity; membership is registration.
COMPILED = {
    r"\neg":      (r"\neg a = \mathcal{K} \Delta a", "prefix"),
    r"\wedge":    (r"a \wedge b = a \cap b", "infix"),
    r"\vee":      (r"a \vee b = \mathcal{K} \Delta ((\mathcal{K} \Delta a) \cap (\mathcal{K} \Delta b))", "infix"),
    r"\implies":  (r"a \implies b = \mathcal{K} \Delta (a \cap (\mathcal{K} \Delta b))", "infix"),
    r"\in":       (r"x \in a \iff x \cap a = x", "infix"),
    r"\subseteq": (r"a \subseteq b \iff a \cap b = a", "infix"),
    r"\cup":      (r"a \cup b = \mathcal{K} \Delta ((\mathcal{K} \Delta a) \cap (\mathcal{K} \Delta b))", "infix"),
    r"\setminus": (r"a \setminus b = a \cap (\mathcal{K} \Delta b)", "infix"),
}

# ---------------------------------------------------------------- Sema → nodes

def defn_lhs(c: str) -> str:
    """A conjunct's left-hand side: the text before its defining sign
    (`=`, `:=`, `\iff`, `:\iff`, `\leftrightarrow`, `:\leftrightarrow`)."""
    c = strip_binder(c)
    c = re.sub(r"\s*:=\s*|\s*:\s*\\iff\s*|\s*:\s*\\leftrightarrow\s*|\s*=\s*|\s*\\iff\s*",
               " § ", c, count=1)
    return c.split("§")[0]

def split_sema(sema: str):
    """Split a Sema field into conjuncts. A top-level `\wedge` splits only when
    the accumulated part is a COMPLETE CLAUSE — balanced and carrying a defining
    sign (`=`, `:=`, `\iff`, ...) anywhere inside — so an inner `\wedge` stays
    whole (`t \le s \wedge t \neq s`) AND an `\iff`-body's own conjunction stays
    whole (`\mathcal{F}(G_1,s_1) \wedge \ldots = \ldots` inside a `:\iff` rhs).
    Normalize FIRST (dropping `\bigl`/`\Bigl` wrappers), so a corpus that wraps
    its whole Sema in `\bigl( ... \bigr)` splits into its conjuncts."""
    sema = strip_binder(sema.strip())
    sema = normalize(sema)
    sema = strip_outer_pair(sema)
    # AN IMPLICATION-FORM BODY (`premise \implies (definitions)`) defines the
    # RIGHT side; the premise is a hypothesis, not a definition. Cutting here
    # stops the premise's own `\wedge`s from splitting into fake conjuncts
    # (measured: D.BT.1.7's `\partial_{s_1} G_1 = M - A \wedge ... \implies
    # (G_2,s_2) \circ (G_1,s_1) := ...` leaked its premise into the node).
    # Only a TOP-LEVEL `\implies` is the separator: one buried inside a
    # set-builder (`\Bigl\{ ... : a \in \mathfrak{u} \implies ... \Bigr\}`,
    # D.BT.2.2) is part of the body and must survive.
    k = -1
    depth = 0
    i = 0
    while i < len(sema):
        c = sema[i]
        if c in "{([":
            depth += 1
        elif c in "})]":
            depth = max(0, depth - 1)
        elif depth == 0 and sema.startswith("\\implies", i):
            k = i
            i += len("\\implies") - 1
        i += 1
    if k >= 0:
        sema = sema[k + len("\\implies"):].strip()
    parts, depth, cur, i, sign, iff_at = [], 0, "", 0, False, None
    while i < len(sema):
        c = sema[i]
        if c == "\\" and sema.startswith("\\wedge", i) and depth == 0 and sign:
            nxt = sema[i + 6:].lstrip()
            if iff_at is None or nxt.startswith("("):
                # a parenthesised next clause (`a \iff b \wedge (c \iff d)`)
                # is a new conjunct even inside an iff-body
                parts.append(cur.strip()); cur = ""; sign = False
                i += 6; continue
        if c in "{([":
            depth += 1
        elif c in "})]":
            depth = max(0, depth - 1)
            if iff_at is not None and depth < iff_at:
                iff_at = None
        if (sema.startswith(":=", i) or sema.startswith(":\\iff", i)
                or sema.startswith(":\\leftrightarrow", i)
                or c == "="):
            sign = True
        if (sema.startswith("\\iff", i) or sema.startswith("\\leftrightarrow", i)
                or sema.startswith(":\\iff", i) or sema.startswith(":\\leftrightarrow", i)):
            iff_at = depth          # a relational body: its own wedges stay whole
        cur += c; i += 1
    if cur.strip(): parts.append(cur.strip())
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

UNSUPPORTABLE = re.compile(r"\\begin\{|\\operatorname|\\\{|\\langle|\\rangle")

def conjunct_holdable(c: str) -> bool:
    """Can the engine's grammar hold and the emitter render this conjunct?
    Refused (each measured on the BT corpus): environments and set-braces;
    implication-form bodies; the iteration family (\sum/\prod/\int);
    transpose or conjugate annotations (\mathrm, `(...)^*`); two depth-0
    `=` (a chain); a comma inside parens (a tuple `(u,v)`)."""
    if UNSUPPORTABLE.search(c):
        return False
    B = chr(92)
    for pat in (B + B + "implies", B + B + "sum", B + B + "prod", B + B + "frac",
                B + "b(?:int|iint)" + B + "b", B + B + "mathrm"):
        if re.search(pat, c):
            return False
    if "^*" in c or B + "frac" in c:
        return False
    if B + "iff" in c and " " + B + "wedge " in c:
        # a connective applied in the rhs of an iff (`t < s \iff t \le s \wedge t \neq s`)
        # cannot be rendered (the dual-use `_fn` split has no Lean declaration)
        return False
    depth = 0
    eqs = 0
    for ch in c:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth = max(0, depth - 1)
        elif ch == "," and depth >= 1:
            return False
        elif ch == "=" and depth == 0 and eqs < 2:
            eqs += 1
    return eqs < 2
def canon_sema(conjs) -> str:
    """The engine's Sema shape for ONE conjunct: `lhs = rhs` or `lhs \iff rhs`.
    No outer parentheses (measured: a body that starts with `(` is refused at
    Lex 0..0), and `\iff` links a relational definition to its body."""
    def one(c):
        c = strip_binder(c.strip())
        c = re.sub(r"\s*:=\s*", " = ", c)
        c = re.sub(r"\s*:\s*\\iff\s*", lambda m: " \\iff ", c)
        c = re.sub(r"\s*:\s*\\leftrightarrow\s*", lambda m: " \\leftrightarrow ", c)
        return normalize(c)
    return one(conjs[0]) if len(conjs) == 1 else " \\wedge ".join(one(c) for c in conjs)

# ---------------------------------------------------------------- proofs

def split_eqs(rhs: str):
    """Split a chain `A = B = C` into its steps at top level (the row grammar
    is one step per row; the tag that justifies the chain goes on every step)."""
    steps, depth, cur, i = [], 0, [], 0
    while i < len(rhs):
        c = rhs[i]
        if c in "{([":
            depth += 1
        elif c in "})]":
            depth = max(0, depth - 1)
        if depth == 0 and c == "=" and cur[-1:] != ["="]:
            steps.append("".join(cur).strip()); cur = []
            i += 1; continue
        cur.append(c); i += 1
    if cur: steps.append("".join(cur).strip())
    return [s for s in steps if s]

def convert_proof(proof: str, cites: dict) -> str:
    """One aligned Latex proof into the engine's chain rows: `&&` alignment
    noise and inline `[\text{...}]` tags stripped, the DB's own citations
    appended bracketed, and a chained rhs split into one row per `=` step."""
    proof = re.sub(r"\\blacksquare", "", proof)
    body = re.sub(r"^\\\[?\\begin\{aligned\}", "", proof)
    body = re.sub(r"\\end\{aligned\}\\\]?$", "", body)
    out = []
    first = True
    for i, row in enumerate([r.strip() for r in body.split("\\\\") if r.strip()]):
        m = re.match(r"^(.*?)&=\s*(.*?)$", row)
        if not m:
            continue
        lhs, rhs = m.group(1).strip(), m.group(2).strip()
        rhs = re.split(r"\s*&&\s*", rhs, maxsplit=1)[0]
        rhs = re.sub(r"\[\s*\\text\{[^{}]*\}\s*\]\s*$", "", rhs).strip()
        rhs = normalize(rhs)
        if "\\{" in rhs or "\\}" in rhs:
            continue                      # a set-builder inside a step: the grammar cannot hold it
        if re.search(r"(?:^| )(?:\\implies|\\wedge|\\sum|\\prod|\\iint|\\int)(?: |_|\^)", rhs):
            continue                      # an implication/iteration step (with or without a mod
                                          # glued on: `\sum_{e \in E_{G_1}}`): the row surface
                                          # cannot hold it
        if re.search(r"\\frac\b|\\dfrac|\\tfrac", rhs):
            continue                      # a fraction in a step: no Lean term for it
        if re.search(r"\d\^\{(?=[^0-9}])|(?<=\d)\^\{", rhs) and re.search(r"\d\^\{[^}]*[A-Za-z+]", rhs):
            continue                      # `2^{1+1}`/`2^{n+1}`: a braced exponent with a letter or
                                          # operator inside — the mod-argument grammar cannot
                                          # hold an expression (measured on T.T.BT.0.4's row)
        cite = cites.get(i, [])
        # THE UNION AND THE INFINITY IDENTITIES ARE PROVED OVER THE RING'S
        # LOGIC — the `𝔏 Δ ℛ Δ (ℛ ∩ 𝔏) = 𝔏 ∪ ℛ` closure regroups `ℛ ∩ 𝔏` and
        # `𝔏 ∩ ℛ` under T.BT.0.1's commutativity conjunct, which the DB's own
        # citation does not name. One honest extra citation, on the rows that
        # use the identity, is cheaper than an engine rule that may over-close.
        if ("\\cup" in rhs or "\\infty_{\\mathfrak{E}}" in rhs) and not any(
            t.startswith("T.") for t in cite
        ):
            cite = cite + ["T.BT.0.1"]
        tag = "[" + ", ".join(cite) + "]" if cite else ""
        steps = split_eqs(rhs)
        if not steps:
            continue
        lhs2 = normalize(lhs) if lhs else ""
        if lhs2 and "_" + chr(92) + "mathcal" not in lhs2 and chr(92) + "_{" not in lhs2:
            # EVERY source row with an explicit lhs opens ITS OWN chain: the
            # corpus proves each lemma under its own left side
            # (`\mathfrak L(^+t) &= ...` after the `\emptyset \Delta a` lemma),
            # and the engine's chain format starts each chain at a bare row.
            out.append(lhs2)
        first = False
        for s in steps:
            out.append(f"  = {s} {tag}".rstrip())
    return "\n".join(out)

# ---------------------------------------------------------------- atoms

def usage_shape(tok: str, texts) -> str:
    """Decide the glyph line shape from how the corpus writes the token:
    between two expression sides -> infix; applied to an argument -> prefix;
    `\| x \|` -> collector; otherwise bare."""
    if tok == r"\|":
        return r"\| x \|"
    # A `\command` that follows the token is an OPERAND only when the command is
    # not itself an operator or a structural delimiter. Without this, `\pm I_2\}`
    # (the `\}` that closes a set) voted `I_2` a PREFIX glyph — one spurious vote
    # outvoting 152 bare uses, and `\sigma_0 = I_2` then read the identity as a
    # unary function (`R.I_2 ...`), which Lean refused.
    if not hasattr(usage_shape, "_opcmds"):
        usage_shape._opcmds = operator_commands(texts)
    opcmds = usage_shape._opcmds
    infix = 0; prefix = 0; bare = 0
    for t in texts:
        start = 0
        while True:
            p = t.find(tok, start)
            if p < 0:
                break
            before = t[p - 1] if p > 0 else ""
            after = t[p + len(tok)] if p + len(tok) < len(t) else ""
            expr_b = bool(re.search(r"[\w}\])]", before))
            expr_a = bool(re.search(r"[\w\{(\\]", after)) or after == "("
            if after == "\\":
                cm = re.match(r"\\([A-Za-z]+|[^A-Za-z])", t[p + len(tok):])
                if cm:
                    cmd = cm.group(1)
                    # a non-letter command (`\}`, `\,`) is never an operand start;
                    # a letter command that is itself an operator/delimiter is not
                    # the START of the token's operand either.
                    if not cmd[0].isalpha() or cmd in opcmds:
                        expr_a = False
            # `-` between two SPACED sides is the corpus's BINARY subtraction
            # (`(b - a) + p \cdot (c - b)`), not the unary `-1`/`x^{-1}` the
            # adjacency test sees; a spaced use is counted by skipping ONE space.
            if tok == "-":
                if before == " ":
                    j = p - 2
                    while j >= 0 and t[j] == " ":
                        j -= 1
                    if j >= 0:
                        expr_b = bool(re.search(r"[\w}\])]", t[j]))
                if after == " ":
                    j = p + len(tok) + 1
                    while j < len(t) and t[j] == " ":
                        j += 1
                    if j < len(t):
                        expr_a = bool(re.search(r"[\w\{(\\]", t[j])) or t[j] == "("
            if expr_b and expr_a:
                infix += 1
            elif expr_a:
                prefix += 1
            else:
                bare += 1
            start = p + len(tok)
    if infix >= max(prefix, bare, 1):
        return "infix"
    if prefix > 0:
        return "prefix"
    return "bare"


def operator_commands(texts) -> set:
    """The commands the corpus writes BETWEEN expressions: its infix operators
    and structural delimiters. A token followed by one of these is NOT applied
    to an operand — `I_2 \otimes I_2` is `I_2` then the ring of `\otimes`, and
    `\{\pm I_2\}` closes a set after `I_2`. A space is skipped when reading a
    command's neighbours, exactly as the `-` case does for subtraction."""
    ops = set()
    for t in texts:
        for m in re.finditer(r"\\([A-Za-z]+)", t):
            cm = m.group(1)
            def side(ch):
                return bool(re.search(r"[\w}\])]", ch))
            j = m.start() - 1
            while j >= 0 and t[j] == " ":
                j -= 1
            before = t[j] if j >= 0 else ""
            k = m.end()
            while k < len(t) and t[k] == " ":
                k += 1
            after = t[k] if k < len(t) else ""
            if side(before) and (side(after) or after == "("):
                ops.add(cm)
    # structural delimiters that never sit between two expressions
    ops.update(["left", "right", "bigl", "bigr", "Bigl", "Bigr", "big", "Big",
                "biggl", "biggr", "Biggl", "Biggr", "bigcap", "bigcup",
                "bigvee", "bigwedge", "prod", "sum", "iint", "int", "oint"])
    return ops


def coverage_tokens(tex: str) -> list:
    """The coverage scanner's view of a text (crates/build/src/coverage.rs):
    a control keeps a brace sub/superscript only when it has no whitespace
    (`\infty_{\mathfrak{E}}` yes, `\bigvee_{t \in \tau}` no), drops a bare
    digit/letter attach (`\Phi_0` -> `\Phi`), and attaches ONE direct braced
    group (`\frac{\pi}{4}` -> `\frac{\pi}`)."""
    out = []
    i = 0
    while i < len(tex):
        c = tex[i]
        if c == "\\":
            m = re.match(r"\\([A-Za-z]+|[^A-Za-z])", tex[i:])
            if not m:
                i += 1; continue
            base = m.group(1)
            i += 1 + len(base)
            tok = "\\" + base
            while i < len(tex) and tex[i] in "_^" and i + 1 < len(tex) and tex[i + 1] == "{":
                j = i; depth = 1; k = j + 2
                while k < len(tex) and depth:
                    if tex[k] == "{": depth += 1
                    elif tex[k] == "}": depth -= 1
                    k += 1
                if not re.search(r"\s", tex[j + 2:k - 1]):
                    tok += tex[j:k]
                i = k
            j = i
            while j < len(tex) and tex[j] == " ":
                j += 1
            if j < len(tex) and tex[j] == "{":
                depth = 1; k = j + 1
                while k < len(tex) and depth:
                    if tex[k] == "{": depth += 1
                    elif tex[k] == "}": depth -= 1
                    k += 1
                tok += tex[j:k]
                i = k
            else:
                i = j
            out.append(tok)
        else:
            i += 1
    return out

def synthesize_atoms(used, homed, texts, skipped, taken):
    """Declare D.ATOM nodes for every glyph the corpus writes that no D node
    homes: glyph line by usage shape, `Type: R.<field>` per the corpus's own
    ground vocabulary. Mutates `taken` (the field names already used) and
    returns {token: (field, arity)} for the ground's root class."""
    # the coverage scanner's own tokens: `\Phi_0` reads as `\Phi`, `\frac{\pi}{4}`
    # as `\frac{\pi}` — each such variant is a separate glyph the corpus must home
    used = set(used)
    for t in texts:
        used |= set(coverage_tokens(t))
    # every attached form may ALSO be read as its bare control (`\bigwedge_{k=1}^{6}`
    # and `\Phi_0` both scan as the bare control in some statement) — declare the
    # bare form too, and a glyph in a ligature (`\rho_{\circ}` needs plain `\circ`)
    base = set()
    for t in set(used) | set(homed):
        m = re.match(r"\\([A-Za-z]+)", t)
        if m:
            base.add("\\" + m.group(1))
    used |= base
    # FUNCTION LETTERS: the corpus applies BARE CAPITALS to arguments
    # (`C(p,q)`, `O(n)`, `P(z)`, `S(\sigma_\mu \otimes \sigma_\nu)`) and writes
    # BARE NUMERALS (`P(z) = 0`, `C(p,q) = 1`, `\frac{1}{4}`, `2^{n+1}`) —
    # `tokens_of` swallows bare letters and digits, so they never entered
    # `used`. A letter followed by `(` is a function head, not a metavariable;
    # declaring letters and digit runs lets the lexer resolve them as symbols
    # and the parser read the applications (and the coverage scan a homed
    # glyph for every token a statement writes).
    for t in list(texts):
        for mm in re.finditer(r"([0-9]+)\^([a-zA-Z_]|\{[^{}]*\})|([A-Z])\s*\(|(-?[0-9]+)", t):
            if mm.group(1):
                # a numeral POWER (`2^k`, `2^{n+1}`): the lexer joins the mod
                # into one tex when the full spelling is registered — declare
                # it as the single symbol the corpus reads.
                g = mm.group(1) + "^" + mm.group(2)
            else:
                g = mm.group(3) or mm.group(4)
            if g not in homed and g not in EXEMPT:
                used.add(g)
    missing = sorted(used - homed - EXEMPT)
    # the BARE base of every homed token is itself a glyph the statements can
    # write (`\Omega_N` homed, `\Omega` written) — atomize it separately
    # (a homed base whose declaring node refuses to parse is exactly the
    # unhomed `\Omega` the coverage keeps reporting). NOT a homed glyph's own
    # base: `\wedge` is homed by its Sema (`a \wedge b = a \cap b`), and
    # re-declaring it with a `Type:` stub shadowed the definition with a
    # nullary ground field (`wedge : {α : Sort u} → α`) whose `_fn` variant
    # never existed — every application of `\wedge` then failed.
    bases_of_homed = set()
    for t in list(homed):
        # every control INSIDE a homed token is itself writable:
        # `\mu_{\mathrm{H}}` named means `\mathrm{H}` can be written
        for mm in re.finditer(chr(92) + chr(92) + r"([A-Za-z]+)", t):
            if chr(92) + mm.group(1) not in homed:
                bases_of_homed.add(chr(92) + mm.group(1))
        for mm in re.finditer(r"\{([^{}]*)\}", t):
            bases_of_homed.update(tok for tok in tokens_of(mm.group(1)) if tok not in homed)
    for t in list(used):
        # a font command straight INSIDE a mod (`\mu_{\mathrm{H}}`, `\iint_{\mathrm{SU}(2)^2}`)
        # is itself a glyph the coverage scan reads — the inner braces nest, so the
        # plain `{...}` extraction above misses it; take every `<cmd>{...}` form
        # (skipping any form the corpus already homes, like the bare `\wedge`).
        for mm in re.finditer(chr(92) + chr(92) + r"([A-Za-z]+)(\{[^{}]*\})?", t):
            cand = chr(92) + mm.group(1) + (mm.group(2) or "")
            if cand not in homed:
                bases_of_homed.add(cand)
    missing = sorted((used - homed - EXEMPT) | (bases_of_homed - EXEMPT))
    n = 0
    fields = {}
    for tok in missing:
        n += 1
        if tok in COMPILED and tok not in homed:
            # the compound is CONSTRUCTED, per conversion.md: a Sema body
            # composed from the ring (a raw Type: field would axiomize it).
            # The corpus's OWN definition wins over the compiled form.
            body, shape = COMPILED[tok]
            role = "Role: connective\n" if tok in CONNECTIVE else ""
            lhs = re.split(r" (?:=|\\iff) ", body, maxsplit=1)[0]
            nm = field_for(tok, taken)
            taken.add(nm)
            nmf = re.sub(r"\W+", "_", nm)
            p = OUT / "Era0/Strata0/Definitions" / f"D_ATOM_{n:02d}_{nmf}.qbit"
            p.write_text(f"D.ATOM.{n:02d}. {nm}\n{lhs}\n{role}Sema: {body}\n")
            continue
        if re.fullmatch(r"-?[0-9]+(\^.*)?", tok):
            # NUMERALS are bare glyphs, never operators: a spaced use (`1 - p`
            # in a tuple) derived a prefix `1 a` and the `1` in `\ge 1` refused
            # to sit in operand position.
            shape = "bare"
        elif tok in RELATIONS:
            # the corpus writes its relations SPACED — the adjacency scan votes
            # them bare, the atom loses its infix role, and a prefix glyph then
            # swallows the relation (see RELATIONS)
            shape = "infix"
        else:
            shape = usage_shape(tok, texts)
        if tok in CONNECTIVE:
            role = "Role: connective\n"
        else:
            role = ""
        field = field_for(tok, taken)
        taken.add(field)
        nm = re.sub(r"\W+", "_", field)
        if tok in PRIMITIVES:
            # the ring cell: the corpus's own ground carries these, and only these
            ar = PRIM_ARITY.get(tok, 0)
            fields[tok] = (field, ar)
            glyph = {2: f"a {tok} b", 1: f"{tok} a"}.get(ar, tok)
            # the cell is STILL a glyph of the corpus: the coverage check demands a
            # homing D node for every token the statements write (`^+(t)`, `\tau_0`),
            # and the ground's own declaration is not a node — before this, A.3's
            # newly-parsed statement left `^+` unhomed and blocked every emission.
            if tok == "^+":
                p2 = OUT / "Era0/Strata0/Definitions" / f"D_ATOM_{n:02d}_{nm}.qbit"
                p2.write_text(f"D.ATOM.{n:02d}. {nm}\n{glyph}\nType: R.{field}\n")
        else:
            # the remainder: a STUB — its defining form is a set-builder the
            # engine's surface cannot hold; declared with an explicit Type: so
            # the corpus parses, and reported until it can be constructed
            fields[tok] = (field, 2 if shape == "infix" else (1 if shape == "prefix" else 0))
            glyph = {"infix": f"a {tok} b", "prefix": f"{tok} a", "bare": tok}.get(shape, f"a {tok} b")
            if tok == r"\|":
                glyph = r"\| x \|"
            elif tok == "|":
                glyph = "| x |"
            elif tok == r"\operatorname{im}":
                # `\operatorname{im} T` is written with a space (M_BT_3_1);
                # the adjacency scan read the spaces as bare, like `\deg P`.
                glyph = r"\operatorname{im} a"
                fields[tok] = (field, 1)
            elif tok == r"\deg":
                # `\deg P` is written everywhere with a space (`( \deg P \ge
                # 1`); the adjacency scan reads the spaces as bare. Declare the
                # prefix form explicitly so the application parses.
                glyph = r"\deg a"
                fields[tok] = (field, 1)
            elif tok in (">", "<"):
                # `>`/`<` are written BETWEEN two operands everywhere in the
                # stratum (`w \ge 2 > 1`, `\ln 2 > 0`, `\dim V < \aleph_0`); the
                # spaced-adjacency scan sees `2 > 1` as bare and would declare
                # a prefix `> a` that refuses the infix reading in the fold.
                glyph = f"a {tok} b"
                fields[tok] = (field, 2)
        p = OUT / "Era0/Strata0/Definitions" / f"D_ATOM_{n:02d}_{nm}.qbit"
        p.write_text(f"D.ATOM.{n:02d}. {nm}\n{glyph}\n{role}Type: R.{field}\n")
    return fields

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

    used = set()
    texts = []
    all_fields = {}
    blocks = conn.execute(
        "SELECT id, kind, name FROM block ORDER BY ord"
    ).fetchall()
    blocks = [b for b in blocks if b["id"].startswith(("A.", "D.BT", "T.BT", "M.BT"))]
    for b in blocks:
        fields = {f: field_text(conn, b["id"], f) for f in block_fields(conn, b["id"])}
        all_fields[b["id"]] = fields
        for name in ("Stmt", "Sema", "Type", "Proof"):
            t = fields.get(name, "")
            if t:
                texts.append(normalize(t))
                used |= set(tokens_of(normalize(t)))

    n_def = n_thm = n_m = n_a = n_skip = 0
    skipped = []
    chain = []                      # (class name) per A block, in ordinal order
    homed = set()                   # the glyph tokens the D nodes declare
    type_homes = {}                 # token -> (field, arity) via `Type: R.<field>`
    taken_fields = set()

    for b in blocks:
        bid, kind = b["id"], b["kind"]
        fields = all_fields[bid]
        ann_name = (b["name"] or "").strip()
        nm = ann_name or bid.replace(".", "_")
        fname_base = re.sub(r"[^A-Za-z0-9_.+^<>=*-]+", "_", nm) or bid.replace(".", "_")
        prose = (fields.get("annotation") or "") .strip().replace("\n", " ")
        prose_line = (f"{'Phys' if b.get('field_kind') == 'Phys' else 'Math'}: {prose}\n"
                      if prose else "")
        if kind == "A":
            stmt = normalize(fields.get("Stmt", ""))
            (OUT / "Era0/Strata0/Axioms" / f"A_{bid.replace('.','_')}_{fname_base}.qbit").write_text(
                f"{bid}. {nm}\n{prose_line}Stmt: {stmt}\n")
            n_a += 1
            chain.append(re.sub(r"[^A-Za-z0-9_]", "_", nm or "Axiom"))
        elif kind == "D":
            typ = fields.get("Type", "")
            sema = fields.get("Sema", "")
            if sema:
                conj = split_sema(sema)
                groups, order = {}, []
                for c in conj:
                    if re.search(r"\|[^|{}]*\|\^", c):
                        skipped.append((bid, f"norm-power: {c[:80]}")); n_skip += 1; continue
                    if re.search(r"\\mathtt\{set\}\(", c):
                        skipped.append((bid, f"set-builder: {c[:80]}")); n_skip += 1; continue
                    if re.search(r"\\\{[^:]*:", c):
                        skipped.append((bid, f"set-builder: {c[:80]}")); n_skip += 1; continue
                    if re.search(r"\[X\]", c):
                        skipped.append((bid, f"quotient-ring [X]: {c[:80]}")); n_skip += 1; continue
                    if not conjunct_holdable(c):
                        skipped.append((bid, f"unsupportable: {c[:80]}")); n_skip += 1; continue
                    op = head_of(defn_lhs(c))
                    if op in PRIMITIVES:
                        # the ring cell is not re-defined: everything composes
                        # FROM it (conversion.md), and the ring atom carries it
                        skipped.append((bid, f"ring-cell: {c[:60]}")); n_skip += 1; continue
                    if not op:
                        skipped.append((bid, f"no glyph in conjunct: {c[:60]}")); n_skip += 1; continue
                    if op not in groups:
                        groups[op] = []
                        order.append(op)
                    groups[op].append(c)
                emitted_any = False
                first_emitted = False
                if not order:
                    # every conjunct was skipped: the block still EXISTS for the
                    # corpus (theorems cite [D.BT.x.y]) — declare its head glyph
                    # as a stub so the citations resolve
                    firstlhs = defn_lhs(conj[0]) if conj else ""
                    h = head_of(firstlhs)
                    if h and h != "op":
                        glyph = shape_line(firstlhs, h)
                        if h == "|" or h == chr(92) + "|":
                            glyph = "| x |" if h == "|" else chr(92) + "| x " + chr(92) + "|"
                        field = field_for(h, taken_fields)
                        taken_fields.add(field)
                        type_homes[h] = (field, 1 if glyph.startswith(h) else 0)
                        fname = f"{bid.replace('.','_')}_{fname_base}.qbit"
                        (OUT / "Era0/Strata0/Definitions" / fname).write_text(
                            f"{bid}. {nm}\n{glyph}\nType: R.{field}\n")
                        n_def += 1
                    elif h == "op" and typ:
                        skipped.append((bid, f"signature Type, no name: {typ[:60]}")); n_skip += 1
                sub_n = 1
                for gi, op in enumerate(order):
                    entries = groups[op]
                    headlhs = defn_lhs(entries[0])
                    glyph = shape_line(headlhs, op)
                    emitted_any = True
                    if op == "|" or op == chr(92) + "|":
                        glyph = "| x |" if op == "|" else chr(92) + "| x " + chr(92) + "|"
                    if glyph.startswith("a ") and not glyph.endswith(" b"):
                        # a postfix form (`a \circ`) — the format has no postfix line
                        skipped.append((bid, f"postfix glyph: {glyph[:40]}")); n_skip += 1; continue
                    if op == "op" or (glyph.strip() == op and re.match(r"^[A-Za-z]", op)):
                        # an unnameable or letter-headed glyph (`O(n)`, `n_E(v)`)
                        skipped.append((bid, f"letter head: {glyph[:40]}")); n_skip += 1; continue
                    nm2 = nm
                    if len(order) > 1:
                        hc = op.replace("\\", "").replace("{", "").replace("}", "").strip()
                        nm2 = f"{nm} ({hc})"
                    sub = "" if gi == 0 else f".{sub_n}"
                    sub_n += 1
                    if len(entries) > 1:
                        # multi-case: the engine cannot render the body —
                        # declare the glyph with `Type:` (measured)
                        field = field_for(op, taken_fields)
                        taken_fields.add(field)
                        if find_top_op(glyph, op) >= 0 and glyph.startswith("a "):
                            ar = 2
                        elif find_top_op(glyph, op) == 0:
                            ar = 1
                        else:
                            ar = 0
                        type_homes[op] = (field, ar)
                        fname = f"{bid.replace('.','_')}{sub.replace('.','_')}_{fname_base}.qbit"
                        (OUT / "Era0/Strata0/Definitions" / fname).write_text(
                            f"{bid}{sub}. {nm2}\n{glyph}\n{conn_role(op)}"
                            f"{prose_line}Type: R.{field}\n")
                        homed.add(op)
                        n_def += 1
                        if sub == "":
                            first_emitted = True
                    else:
                        body = canon_sema([entries[0]])
                        fname = f"{bid.replace('.','_')}{sub.replace('.','_')}_{fname_base}.qbit"
                        (OUT / "Era0/Strata0/Definitions" / fname).write_text(
                            f"{bid}{sub}. {nm2}\n{glyph}\n{conn_role(op)}"
                            f"{prose_line}Sema: {body}\n")
                        homed.add(op)
                        n_def += 1
                        if sub == "":
                            first_emitted = True
                if not first_emitted and order:
                    # the block's own id must exist for citations ([D.BT.1.4]):
                    # the first head was skipped (postfix/letter shape) — declare
                    # the head's bare glyph so the id resolves
                    h2 = order[0]
                    field = field_for(h2, taken_fields)
                    taken_fields.add(field)
                    fname = f"{bid.replace('.','_')}_{fname_base}.qbit"
                    (OUT / "Era0/Strata0/Definitions" / fname).write_text(
                        f"{bid}. {nm}\n{h2 if h2 in ('|', chr(92) + '|') else h2}\nType: R.{field}\n")
                    n_def += 1
            elif typ:
                (OUT / "Era0/Strata0/Definitions" / f"{bid.replace('.','_')}_{fname_base}.qbit").write_text(
                    f"{bid}. {nm}\n{prose_line}Type: {normalize(typ)}\n")
                n_def += 1
            if not emitted_any and order and not order[0] in homed and globals().get('stub_done') is None:
                pass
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
            body = f"{bid}. {nm}\n{prose_line}Stmt: {stmt}\n"
            if proof.strip():
                body += f"Proof:\n{proof}\n"
            body += f"DOI: {doi}\n"
            (OUT / "Era0/Strata0/Definitions" / f"M_{bid.replace('.','_')}_{fname_base}.qbit").write_text(body)
            n_m += 1

    # ---- the atoms: every token the corpus writes that nothing homes ----
    fields = synthesize_atoms(used, homed, texts, skipped, taken_fields)
    for tok, home in type_homes.items():
        fields[tok] = home
    print(f"atoms: {len(fields)}")

    # ---- the corpus's own ground: contract + the RING CELL + the chain ----
    # conversion.md's floor: only the ring operations, the top, and the
    # formations are primitive. They are the corpus's ground vocabulary; the
    # compounds are Sema-constructed, and nothing else is raw-declared here.
    contract = Path("/home/dsh/workspace/qubitick-engine/prelude/Qubitick/HL.lean")
    gp = OUT / "prelude/Qubitick"
    gp.mkdir(parents=True, exist_ok=True)
    with (gp / "HL.lean").open("w") as f:
        f.write(contract.read_text())
        f.write("\n\n-- ── the corpus's own vocabulary (this project's, not the engine's) ──\n")
        # THE CARRIER IS A FIXED UNIVERSE, NOT A VARIABLE PER CLASS.
        #
        # `{α : Sort u}` with a file-level `universe u` made Lean 4 generalize a
        # NEW universe parameter per class, and the 11-deep extends chain
        # (`ISA → BT → BT_V → BT_V_V → BT_V_V_V → Realm → ... → Realisation`)
        # accumulated them: `Realisation : Type (max (max 2 u_1) u_2)` pinned
        # `R.plus`'s carrier at `Sort 2`, so a module body `R.plus t u` with
        # `t u : Prop` refused (`Application type mismatch`; D_BT_0_5_3/
        # 0_8/2_2/3_2 and several theorems). A FIXED `Sort 1` keeps one carrier
        # the chain cannot lift: `Prop : Sort 1` (i.e. `Prop : Type`), and every
        # field use — module defs and the filled ax rows (`@Delta Prop a b`) —
        # checks against it.
        f.write("class ISA where\n")
        for tok in sorted(PRIMITIVES):
            if tok in fields:
                field, ar = fields[tok]
                args = (" → ".join(["α"] * ar) + " → α") if ar else "α"
                f.write(f"  {field} : {{α : Sort 1}} → {args}\n")
            if ar >= 1:
                # the emitter's dual-use split renders APPLIED uses as
                # `<field>_fn` (crates/emit/src/module.rs) — the name must exist
                f.write(f"  {field}_fn : {{α : Sort 1}} → {args}\n")
        f.write("\n")
        # the STUB class: the corpus-specific objects whose defining forms
        # (set-builders, environments) the engine's surface cannot hold yet.
        # They are declared so the corpus parses, and are the next round's
        # construction work — not part of the ring cell. Chunked, because one
        # class cannot carry more than ~255 fields.
        stubs = sorted((t, hv) for t, hv in fields.items() if t not in PRIMITIVES)
        CHUNK = 100
        prev = "ISA"
        i = 0
        while i < len(stubs):
            chunk = stubs[i:i + CHUNK]
            i += CHUNK
            name = "BT" if prev == "ISA" else prev + "_V"
            f.write(f"class {name} extends {prev} where\n")
            for tok, (field, ar) in chunk:
                args = (" → ".join(["α"] * ar) + " → α") if ar else "α"
                f.write(f"  {field} : {{α : Sort 1}} → {args}\n")
                if ar >= 1:
                    # the emitter's dual-use split renders APPLIED uses as
                    # `<field>_fn` — the name must exist (measured: `R.mathfrak_L_fn`
                    # named by `\mathfrak{L}(t)` with no stub-side declaration)
                    f.write(f"  {field}_fn : {{α : Sort 1}} → {args}\n")
            f.write("\n")
            prev = name
        # the A-block chain the emitter's section variables name.
        for cname in chain:
            f.write(f"class {cname} extends {prev} where\n\n")
            prev = cname

    print(f"D: {n_def}  T: {n_thm}  M: {n_m}  A: {n_a}  skipped: {n_skip}  atoms: {len(fields)}")
    print("skipped sample:", skipped[:12])

if __name__ == "__main__":
    main()
