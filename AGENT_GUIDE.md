# AGENT_GUIDE.md — how qubitick-engine works

This file maps the whole engine, end to end: the corpus format, the compiler pipeline, the
server, the CLI, and the two web apps, with the file or crate each claim lives in. It
describes the code **as it is**. If a sentence here stops being true, fix the sentence —
never keep a stale document as provenance.

The repo is a Cargo workspace (edition 2024) with a static web client under `web-next/`.
Lean 4.35.0 is required; `./toolchain` prefixes every cargo/lean command (the distro `cargo`
cannot parse the workspace). Branch `dev` is the working branch; `master` only moves on an
explicit instruction.

```
corpus (a directory of .qbit files, the charter Canon.qbit)
   │
   ▼
parse/ingest ──► SQLite symbol table (crates/db) ──► server state (one active project)
   │                                                     │
   ▼                                                     ▼
coverages/emit (crates/build): coverage check → split tiers → emit Lean 4
   │                                                     ▼
   ▼                                               REST API + static web (crates/server, crates/api)
emitted modules: per-file | lake package | lake --mesh        │
   │                                                     ▼
   ▼                                            two pages, one module tree (web-next/js)
lean 4.35 + lake build = the honest check           index.html (canvas) · shell.html (engine host)
```

---

## 1. The corpus — what the engine reads

A **corpus is a path** on the server. The engine ships no corpus of its own; any directory
whose charter is `Canon.qbit` is a project. `crates/api/src/state.rs::list_projects` scans
the projects root (`--projects`, or `QUBITICK_PROJECTS`); the project's id IS its directory
path.

Layout (`README.md` §1, `corpus-templates/algebra/`):

```
my-corpus/
  Canon.qbit                               the charter (prose + headers; NOT a node)
  Era0/Strata0/Axioms/A1_Comm.qbit         an A block
  Era0/Strata0/Definitions/D_A_00_Carrier.qbit
  Era0/Strata0/Theorems/T_A_01_MulTwo.qbit a T block
  prelude/Qubitick/HL.lean                 the ground: the ONE file the project owns
```

- **Charter headers**: `Id:` (scope and module name derive from it), `Kind:`, `Module:`,
  `Note:`, optional `LeanDir:` and `Require:` (Lake requirements), `Precedence:` lines
  (loosest first). The compiled artifact `canon.bit` (node census + theorem graph +
  acyclicity) is written by a green build; it is never an input.
- **Node headers**: `<K>.<tier>.<n>. <Name>` — `A.` axiom, `D.` definition, `T.` theorem,
  `M.` imported system. **A node's identity is kind + tier + number** (`D.BT.0.7` names
  definition 7 in tier `BT.0`); a citation without a tier (`[D.7]`) names the number in any
  tier.
- **The glyph line** is the first bare line: what the node declares, and its fixity
  (`a + b` infix, `^+ a` prefix, `\Vert x \Vert` collector). A line that states no glyph
  (three tokens, middle not an operator) is refused by name.
- **Fields** (closed list): `Type:`, `Sema:`, `Role:`, `Proof:`, `Falsify:`, `Math:`,
  `Phys:`, `Stmt:`, `DOI:`; calibration nodes add `Symbol:`, `QUnits:`, `Dims:`, `Rate:`.
- **Proof chain**: statement rows `lhs = rhs [Cite]`, the closing term `⊢ t`, and `∎`.
  A row that is none of the known shapes is refused, and the build names the file and row.
- **The ground** (`prelude/Qubitick/HL.lean`): imported by every emitted module, never
  written by the engine after `seed`. `qubitick seed --preset init|mathlib|bare|custom`
  writes it; `scaffold` SUGGESTS the class chain its A blocks imply (the engine writes no
  `class` itself); `hash-ground` prints its hash; `build --frozen <hash>` pins it (a build
  whose ground hashes differently is refused). `R.` in `Type: R.plus` is the corpus's word:
  the emitter renders exactly what follows `Type:` — it infers no instance and knows no math.

What each block emits:

| block | is | emits |
|---|---|---|
| A | vocabulary + composition of the display | nothing — its law becomes a class field in the GROUND |
| D | a glyph's home (`Type:` = the ground has it; `Sema:` = the corpus defines it) | `def` / `inductive`, or a reference |
| T | a theorem over composed glyphs, with `Proof:` | `theorem` |
| M | an imported system the corpus relies on and does not rederive | nothing — an admitted premise, counted and citable (`Stmt:`/`DOI:` carry it); an M block that carries a `Proof:` is a *derived* premise, not an admitted one |

The engine writes **no `axiom`**, ever — not for a primitive, not for a cross-module
definition. The one exception is an *admitted theorem*, and that is the corpus asking.

## 2. The engine owns no glyph

`crates/model/src/format.rs` is the engine's **only alphabet**: `=`, `:=` (the defining
relation, spelled as authors spell it), `\leftrightarrow`/`\iff`/`:\iff`, the arrows
(`\to` family), `\forall`/`\exists` with their sort-introducing `:`, and the citation
corners. Everything else that a corpus writes — `\Delta`, `\tau`, `\mathbb{Z}`, `⊙` — is
declared by the corpus or the build fails **naming the glyph**.

- **Coverage invariant** (`crates/build/src/coverage.rs`, phase 0 of `run_pipeline`):
  `glyphs(A_era_stratum) ⊆ glyphs(D_era_stratum)` — every glyph an A (or any) node writes
  must be declared by a D node in the same era/stratum, read from what D nodes declare
  (glyph line + `extra_symbols` + formation ctors), never from `symbols.home_node`. An
  undeclared operator is a parse error; undeclared glyph = build failure.
- **Declaration surface** (three things, nothing else decides them): fixity from the glyph
  line's shape (or `Role:` when the shape is ambiguous — `connective`, `relation`, `null`,
  `nullity`, `infix`, `prefix`, `collector`); classification from the shape or `Role:`;
  a **home** from `Type:` (`Type: HMul.hMul` = the glyph IS that name, every use renders it;
  `Type: R.plus` = the ground's instance member). `Type:` and `Sema:` on one node are
  refused; a `Type:` *signature* under a `Sema:` is a typed definition and stays legal. A
  `Type:` that is a signature and no name gives the glyph no home — the build says so.
- **Formations**: a `Sema:` body shaped `\tau = \tau_0 \vee (^+ \tau)` declares the carrier
  and its constructors (with their argument sorts) → the emitter writes
  `inductive C : Type | ctor : A → C` plus `def ctor : A → C := C.ctor`. `form_bodies.ctors`
  (JSON) carries the ctor list — without it a formation loaded as CONTEXT emits no inductive
  and the carrier collapses to `Prop`. `SCHEMA_VERSION` is 3.
- **Ingest order traps** (all measured): phase A parses each file with an empty context, so
  a declared kind appears only because the metadata pass runs twice; the declaring node owns
  its glyph's `home_node` (not the first user); a formation's ctors are marked `kind='ctor'`
  only after every declaration is recorded (a ctor may have its own declaration node); a
  `Sema:` body treats the corpus's declared connectives as TERMS (`parser::in_sema_body`).
- **Guard**: `crates/build/tests/no_glyph_names.rs` fails if a corpus glyph appears as a
  string literal in production code. Deleted symbol-class machinery must not return.

## 3. The build pipeline

`crates/build` (with `crates/parse`, `crates/ingest`-era logic in `crates/build/src`,
`crates/emit`, `crates/lean`, `crates/model`, `crates/ctx`, `crates/db`).

**Two contexts, two questions** (the interface vs the build): what the PROJECT knows is
`queries::symbols_all → Ctx::from_rows(SCOPE, all)` in `state::open_project` — the
interface's context (symbols, parsing a buffer, autocite; `SCOPE` is a label, not a place).
What a FILE sees is `pipeline::scope_ctx(conn, path, cache)`, built from `scope_of_path`
and shared per scope. `run_pipeline` and `build_file` take no ctx from callers —
`symbols_in_scope` is the scope-shaped read. This is why directory names matter: era/strata
names are the corpus's ledger order (`Era0/Strata0` is the default, not a fact about
somebody else's corpus), and a rename that moves a cited theorem later breaks exactly those
theorems.

Other rules:

- **The charter is not a node**: `qubitick_build::walk_qbit` skips `Canon.qbit` by name, and
  it is the only walker — `/api/files`, `/api/build` and `tests/mock/server.mjs` all
  describe the corpus through it.
- **Ground assembly**: `ground::assemble` = base (prelude checkout, or embedded) with the
  project's `LeanDir` laid over it; `ground::check` proves the emitter contract;
  `ground::for_check` stamps both into `/tmp/qubitick-ground-<hash>` so repeated checks
  reuse one ground and an edit rebuilds it. The per-file check receives it as `LEAN_PATH`.
- **Imports replace axioms**: a glyph another module defines → `import <module>`; the build
  compiles the corpus as one package (each module after its imports; `lean <file>` alone
  writes no olean). Trap: imports must come from what the module WRITES, or every module
  imports every other.

**Phases**: ingest the corpus into the DB → coverage check → `split_tier` (M-tier keeps its
prefix) → emission. Emission writes four constructs only — `def`, `inductive`, `theorem`,
reference — dependency-ordered.

**The three emission shapes, and each one's honest check** (`.lake/src` is NOT pruned by
`lake --no-build` — delete `project/.lake` when switching shapes, or `lake build` reports
failures from files the current shape never wrote):

1. **Per-file corpus check** — `qubitick build <root>`: every emitted file checked with
   bare `lean <file>` and the shipped prelude, no imports beyond it. Expect `verified:`
   equal to the node count, 0 failures/cycles/duplicates. Necessary, NOT sufficient:
   Lean's `autoImplicit` turns an undeclared lowercase identifier into a fresh implicit
   variable, so the corpus's sorts are hypothetical in this shape.
2. **Per-node Lake package** — `qubitick lake <root>`: one module per node, `lake build`
   (which also invokes the C code generator: `noncomputable` is required for a `def` that
   applies an uninterpreted symbol). Expect `built: true`, one module per node.
3. **Meshed scope package** — `qubitick lake --mesh <root>`: a ground per era plus one
   module per scope, importing an earlier scope rather than assuming its theorems. The ONLY
   shape where Lean sees the generated sorts declared — the honest check. (`lake --help`
   states the meshed shape's status; when the question is whether the emission actually
   type-checks, prefer it.)

**Hard limits**: a class in the ground cannot be written over a type a module declares (a
law about the corpus's own formation is a T block, not an A block); Mathlib must be fetched
by Lake — the sandbox has no Mathlib, so a Mathlib corpus can only be emitted, not built.

## 4. The server and API

`crates/server` (entry binary) + `crates/api` (router + handlers) + `crates/db`.
`qubitick-server --root <app root> --projects <dir>`; the app root holds the server's own
files (settings, saved layouts). There is no `--project` flag: the client wires a path in
(`POST /api/projects`), and `POST /api/project` switches which project the engine serves.
`POST /api/build` builds `state.corpus()`.

**The route table** (`crates/api/src/router.rs`) is the engine's half of a parity pair: a
route the client can name is a route the engine mounts, and the other way round —
`tests/unit/routes.test.mjs` compares it with `web-next/js/defaults/endpoints.js` in both
directions (a server route the client does not call must say why it is exempt). The client
half (`web-next/js/defaults/endpoints.js`) is the ONLY place a route string lives (lint
rule a). Main groups:

| group | routes |
|---|---|
| corpus | `GET /api/files`, `GET /api/file` (+POST save), `GET /api/symbols` (+POST add), `GET /api/graph`, `GET /api/stats`, `GET /api/palette`, `GET /api/axioms` (a file's axiom footprint) |
| projects | `GET/POST /api/projects`, `POST /api/projects/forget`, `GET/POST /api/project` (use/switch) |
| language | `POST /api/parse`, `POST /api/ast`, `GET/POST /api/ir`, `POST /api/hl`, `GET /api/lean`, `POST /api/slate`, `POST /api/goal`, `POST /api/latex` |
| proof | `POST /api/autocite` (one bridging citation), `POST /api/steps` (reachable rewrites), `POST /api/rows` (per-row verdicts), `POST /api/rewrite`, `POST /api/induce`, `POST /api/expand` |
| navigation | `GET /api/cite` (node+statement+file for a tag), `GET /api/citations` |
| state | `GET/POST /api/settings`, `GET /api/diagnostics`, `GET /api/pdf`, `POST /api/handwrite` |
| websocket | `/ws/check`, `/ws/slate`, `/ws/build` |

`GET /api/pdf` answers the whole corpus as a document: every node's statements and proof
rows, `\hypertarget` on every citable statement, `\hyperlink` on every tag (generated by
`crates/build/src/pdf_doc.rs`, typeset by `crates/pdf`; compiling needs `tectonic`).
`GET /api/graph` nodes carry `label` — the client's label is the node's name, not the
raw id. A `.qbit` line has a ROLE (`js/app/qbit-lines.js`), which is how the
render tile and the editor decide what is mathematics and what is prose.

## 5. The CLI

`crates/cli` (`qubitick <command>`), each language command mirroring an API route:

`files`, `palette`, `autocite`, `steps`, `rows`, `pdf` (`--latex` prints the document),
`build` (`--frozen <hash>`), `scaffold` (`--namespace`, `--write`), `hash-ground`, `seed
--preset init|mathlib|bare|custom`, `prelude-check`, `lake` (`--no-build`, `--mesh`),
`parse <file>`, `axioms <root> <file>`, `emit <file>`. Scope rule: a command WITH a file
uses the file's own scope; one without (`autocite`, `lake`) uses `cli::corpus_scope` — the
first node's scope, else the corpus path's scope. `qubitick parse` prints `scope`, `symbols`
and `ast`, because an empty context otherwise answers `Var("<whole statement>")` and looks
like a parsed corpus.

## 6. The web client

The client is `web-next/`: **two pages over one module tree** (`web-next/js/README.md` is
its own doc; keep both current). `index.html` (the canvas — a pannable world of tiles) and
`shell.html` (the engine host — the workspace as a tree of roots) both load `/js/main.js`,
which picks by the DOM: a `#world` means `js/host/canvas/main.js::bootCanvas`, a `#root`
means `js/engine/index.js::createEngine`. **The canvas and the shell are separate apps.
`js/defaults/wiring/*` and `js/defaults/presets/*.json` belong to the shell; editing them
never changes the canvas, and `loadWiring` never runs on the canvas page.**

### 6.1 The pane contract

A pane is `{ kind, title, ports: { in, out, call }, create(ctx) → { mount, unmount, in, out, call } }`
and runs in either app because both hosts hand it the same `ctx` (`js/host/canvas/services.js`
is the canvas's; the engine host supplies the same fields): `data` (the corpus the app has
loaded), `editor`, `url(name)` (route lookup ONLY — never a literal path), `ui`, `wires`,
`projects`, `params`. **Ports are the only coupling between panes**; a removed wire
delivers `undefined` = "gone", not "empty". In-ports may be value ports (`valuePort()`) or
handlers (`in: { corpus(v) { … } }`); both hosts read both conventions through
`js/app/pane-ports.js::bindPanePorts`. The canvas's kinds and ports are one table
(`web-next/js/host/canvas/panes.js`); `js/panes/source-of.js::MODULE_OF` maps kinds to
their module files.

### 6.2 The canvas host

Assembly is three passes over one app object, then a boot: `attachCore` (state/helpers:
documents, corpus, server, console) → `attachWiring` (the object graph: registry, mount
table, tile factory, node graph, themes, clusters) → `attachRuntime` (what runs: view,
input, chrome, wire switch, prefs, storage) → `bootCanvasApp` (`js/host/canvas/boot.js`:
loop, corpus, themes, wire layer, restore). Order is load-bearing; a name read while wiring
must already exist.

- **Registry + mount table**: `js/host/canvas/panes.js` registers every kind;
  `js/panes/app-mounts.js` is the mount table (kind → module + `after(p, inst)` hooks).
  Four kinds are NOT module-mounted in the canvas — tree, graph, editor, handwrite — they
  need a live object, so `LIVE_MOUNTS` in `js/host/canvas/wiring.js` hands them to
  `js/panes/app-live.js` (`renderTree`, `renderGraph`, `renderEditor`, `renderHandwrite`).
  Every other kind mounts through the pane host (`js/app/pane-host.js`), which binds the
  pane's declared ports to the app's by-name sources and to wires (`p._ins`).
- **The shipped arrangement** (`js/world/home.js`): writing root (tree, editor, render,
  goal), reference root (graph, symbols, stats), console root — and the **project/corpus
  pair** above the reference column. The first view frames the writing root AND the pair;
  nothing off screen is built (`js/world/tile-mount.js`), and the corpus tile is where the
  interface gets its corpus, so a first view that excluded it would open an empty app.
  "Default view" and the boot frame through the same function. `ensureCorpus()` rebuilds
  the pair (and `ensureProjectWire()` re-wires it) for a workspace saved before the pair
  existed.
- **Restore**: the boot's settings restore is async and rebuilds every tile after first
  paint; `window.__boot` holds that promise — a UI test must await it before touching a
  tile.

### 6.3 THE DATA PATH — the canvas, end to end (this is the part to get right)

1. **Project tile** (`js/panes/project.js`) publishes the project it names. On mount its
   out-port is registered as a named source (`app-mounts.js` `after` → `registerSource(p.id
   + '_project', port)`), so the wire layer can resolve it.
2. **The wire** `p:project.project → p:corpus.project` is a REAL canvas wire, made by
   `ensureProjectWire()` (`js/host/canvas/boot.js`). It delivers into the corpus tile's
   `project` in-port (the pane host's forwarder + the mount table's `after` handler both
   feed `inst.in.project`).
3. **Corpus tile** (`js/panes/corpus.js`) — "the swap": a corpus tile serves whatever
   project is wired in. On a project it: makes the ENGINE serve that project exactly once
   (`POST /api/project` via `ctx.url('project.use')`, after checking the active project,
   and then telling the app through `loadProjects` so the workspace saves under the right
   project key), then fetches `files.list`, `graph.get`, `stats.get`, `symbols.get` in
   parallel, and publishes `files`, `graph`, `stats`, `symbols` on its four out-ports. Only
   the newest load publishes (`seq`); the ports start with NO value (`valuePort()`), so a
   remount never replays "empty" — unwired is said explicitly instead by publishing `EMPTY`.
   `undefined` on the in-port = wire gone; `null` = source not ready (wait, do not blink);
   the same project twice = same corpus, not a reload.
4. **The app follows the tile** — this is the part that is easy to miss: the app does NOT
   fetch the corpus itself. The mount table's `after` for kind `corpus` calls
   `host.corpusFrom(inst)` → `js/host/canvas/data.js::corpusFrom` subscribes to the four
   out-ports and writes each value into `app.data` (`ctx.data`), then `onCorpusChanged`:
   eager bodies for the first three files, the first file opened into the editor, and
   `repaintData()` — which re-renders every tile that draws the corpus, SKIPPING
   `handwrite`, `corpus` and `project` (rendering those remounts the source and re-subscribes
   it — the measured stack-overflow path). **ONE CORPUS AT A TIME**: following a tile
   unfollows the last one; the newest corpus tile to mount owns the interface.
5. **Panes draw from `ctx.data`**: stats (`js/panes/stats.js`, reads
   `ctx.data.stats/graph/symbols` — it has declared NO in-ports, `ports: { in: {}, out: {},
   call: { refresh } }`, and that is by design), the LIVE tree and graph wrappers
   (`app-live.js`), the symbols pane (glyphs derived from file text — there is no
   privileged symbol table), the editor and render (file bodies).

Wires in the shipped view, measured: `c0:editor.buffer → c0:goal.buffer`,
`c0:editor.cursor → c0:goal.cursor`, `p:project.project → p:corpus.project`.

Consequences that follow from the design: take the project→corpus wire out and the corpus
tile publishes `EMPTY`, `app.data` empties, and the interface empties — that is the swap,
made visible. Adding a corpus tile later (add-tile menu, restored document) is followed the
same way; the boot has nothing to call.

### 6.4 The shell host and its wiring

The shell renders a layout tree (`js/layout/*`, `js/panes/instances.js` mounting panes into
roots). `ws` is the engine's workspace facade (`js/core/ws.js`): `pane(name)` (exact id,
then first kind in layout order), `endpoint(name)`, `wire(src, dst, {map})`
(`js/core/wire.js` — subscribes the source port, `dst.set(mapped(v))`), `on`/`emit` (bus),
`clock`, `modal`, `registerPane`, `scoped(scope)` (disposables tracked). Presets:
`js/defaults/presets/*.json` (device-class layouts) are fetched by `main.js::resolvePreset`;
the layout names its wiring (`wiring: 'standard'`); `js/net/loader.js::loadWiring` runs the
built-in script from `js/defaults/wiring/index.js` (`standard|power|minimal`), or a stored
`wiring:<name>` override.

The flows (`js/defaults/wiring/_flows.js`): `flowsSelection` (nodes/tree selection → editor
file, editor cursor → goal/lean/logo, graph↔nodes highlights), `flowsCheckBuild` (build
events → output/diag), `flowsChrome` (ui events → calls), `flowsData` — the shell's corpus
delivery: it calls the endpoint NODES (`files.list`, `graph.get`, `stats.get`) and pushes
the answers into the panes' declared in-ports (`graph.in.graphData`, `tree.in.files`,
`nodes.in.corpus`) **with existence guards**. Current state, honestly: `stats.in.stats` is
declared nowhere — the stats pane has no in-ports in either host — so the stats push is
inert; a guard like that is a silent no-op, not a wire. Removing a wired or pushed value is
the same question as removing a wire: `undefined`, and the pane falls back to the app's
own value (`js/app/pane-host.js::effective`).

Known shell gap (documented in `web-next/js/README.md`): the shell has no check runner —
the Build button emits `ui:build`, the flow answers over `/ws/build`, but `rerun` calls
`ctx.runCheck`, which only the canvas host supplies.

### 6.5 Ports, wires and the three places a wire silently dies

Delivery mechanics: a wire's value reaches a pane's in-port through
`js/live/wire/host.js::applyInputs`, recomputed on the HUD cadence (`js/world/chrome.js`)
and on structural changes (wire added/removed/selected), writing `p._ins` and calling
`p.onInputs`. An app-port edge that READS a wired port must ask for the recompute first
(`js/app/pane-host.js::through` → `services.applyInputs`). Priority: a connected wire
outranks the app's by-name port; a removed wire hands the app's value back.

A wire can be dead while every file says it is fine — the resolver in order:
`defaultValue(paneId, port)` looks up `PORT_SRC[<tileId>_<port>]`, then
`PORT_SRC[<kind>_<port>]`, then the selection/file conventions, then `results[kind][port]`.
**An unregistered source returns `undefined`, and `collectInputs` DROPS an undefined
source** — the port never enters `p._ins` and nobody notices. Named app sources are
registered by `APP_SOURCES` (`js/host/canvas/services.js`); panes register their own
through the mount table (`after` → `registerSource`). Before claiming a wire works, read
the ground truth: `window.__wire.wires()` (resolved), `window.__bus.PORT_SRC`
(registered sources), and each tile's `p._ins`. `valuePort.subscribe` replays the current
value to late subscribers, so mount order cannot drop the first payload — but a port that
starts with NO value (`valuePort()` vs `valuePort(null)`) does not replay "empty" either.

### 6.6 The canvas interactions that read the corpus

Selection is chrome, not corpus: `js/host/canvas/tile-state.js` (pins = a corpus tile may
follow the active file or be pinned; link = picking in one tile moves what every linked
corpus tile shows). The editor writes proof rows (Enter → `app.autocite`, `js/live/
proof-row.js`), induces cases (Mod+Enter, `js/live/induce.js`), follows citations on PRESS
(`js/live/cite-link.js`, `GET /api/cite`), and the check strip answers per-row verdicts
(`js/live/row-check.js`, `check-strip.js` — `confirmed`/`unconfirmed`/`local`/
`unknown-cite`; "try this" writes a citation tag, never an expression, because the engine
renders reached states in its own curried notation that does not parse back as .qbit). The
verify tile (`js/panes/verify.js`) shows the build verdict, the per-file lean check and the
axiom footprint (`GET /api/axioms`). New-node (`js/panes/new-node.js`) names everything
from the corpus it writes into: lists from `ctx.data.files`, the token from the files
already there, the number as the next free one.

## 7. The gates that keep it honest

- `node tools/check.mjs` — lint + unit + the browser gates, one go.
- `node --test tests/unit/*.test.mjs` — the arithmetic and contracts (camera, tiling,
  layout trees, wires, routes). The routes parity test (endpoints.js ↔ router.rs, both
  directions) lives here.
- `node tools/lint.mjs` — eight rules, each for a measured bug: (a) no `/api/` or `/ws/`
  strings outside `js/defaults/endpoints.js`; (b) no `requestAnimationFrame` outside
  `js/core/frame.js`; (c) no framework imports; (d) no file over 450 lines; (e) no
  `localStorage` outside `js/core/storage.js`; (f) no `getElementById` outside `js/main.js`;
  (g) tools may only import from inside this repo; (h) every file a page names exists.
  Allowances carry reasons and must stay true in both directions.
- `node tools/verify-default-view.mjs [base] [out]` — the shipped arrangement in a real
  browser (`?safe=1`): roots c0/c1/c2 + the project/corpus pair; the first view frames the
  writing root legibly; the corpus tile is on screen at that camera; "default view"
  restores arrangement AND camera after panning; zero console/page errors. It waits on
  `window.__boot`, never a fixed sleep.
- `node tools/shot.mjs <url> <out.png>` — any page to a PNG, failing on a console error.
- `tools/dead-modules.mjs` — walks the import graph from both entries; fails if a module
  under `js/app/` stops being imported.
- Rust: `./toolchain cargo test --workspace` (some tests are gated on `lean --version`
  being callable, which `./toolchain` provides); `crates/build/tests/no_glyph_names.rs` is
  the glyph guard.

## 8. Hard limits and known gaps (current state)

- A class in the ground cannot be written over a type a module declares; a law about the
  corpus's own formation is a T block, not an A block.
- The per-file check is weakened by `autoImplicit`; `lake build` (and `lake --mesh`
  especially) is the honest check — "329/329" from `build` is necessary, not sufficient.
- Mathlib must be fetched by Lake; the sandbox has no Mathlib, so those corpora are
  emitted, not built.
- The corpus's own proof rewriter has a known reach limit (`C.rec` induction hypotheses);
  the check confirms, cannot refute.
- The shell has no check runner (`ctx.runCheck` is canvas-only); Enter conversion is the
  canvas editor's; `POST /api/induce` is still a stub and the chord does not invent cases.
- In the canvas, a `nodes` tile added by hand is empty until something feeds its
  `in.corpus` port — no app source or default wire does.
- Panes only the shell mounts have no checks that drive their own controls.

## 9. Where the pieces live

| concern | place |
|---|---|
| corpus format, declaration alphabet | `crates/model/src/format.rs`, `README.md` §1–3 |
| coverage invariant, build phases, emission | `crates/build/src/coverage.rs`, `crates/build/src` (pipeline, emit), `crates/emit` |
| two contexts (corpus vs scope) | `crates/api/src/state.rs::open_project`, `crates/build/src/pipeline.rs::scope_ctx` |
| ground | `crates/build/src/ground.rs`; `qubitick seed|scaffold|hash-ground|build --frozen` |
| server, router, handlers | `crates/server`, `crates/api/src/router.rs`, `crates/api/src/handlers*.rs` |
| CLI | `crates/cli` |
| client entry, two pages | `web-next/index.html`, `web-next/shell.html`, `web-next/js/main.js` |
| canvas host passes | `web-next/js/host/canvas/{core,wiring,runtime,boot}.js` |
| pane registry, mount table, pane host | `web-next/js/host/canvas/panes.js`, `js/panes/app-mounts.js`, `js/app/pane-host.js`, `js/app/pane-ports.js` |
| the corpus swap + app follow | `web-next/js/panes/corpus.js`, `js/host/canvas/data.js` |
| live wrappers (tree/graph/editor) | `web-next/js/panes/app-live.js`, `js/live/*` |
| wires, ports, delivery | `web-next/js/core/{ws,wire,ports}.js`, `js/live/wire/*`, `js/host/canvas/services.js` (PORT_SRC) |
| shell flows + presets + loader | `web-next/js/defaults/wiring/*`, `js/defaults/presets/*.json`, `js/net/loader.js`, `js/layout/presets.js` |
| routes (the parity pair) | `web-next/js/defaults/endpoints.js` ↔ `crates/api/src/router.rs` |
| PDF document | `crates/build/src/pdf_doc.rs`, `crates/pdf` |
| gates | `tools/{check,lint,verify-default-view,shot,page,dead-modules}.mjs`, `tests/unit/*.test.mjs` |

## 10. Rules for working here

- **Docs describe the current state.** No migration tales, no "this used to be". If a
  document contradicts the code, rewrite the document.
- **Push `dev` after every change** (standing instruction). `master` moves only when asked.
- **Canvas vs shell**: know which app a file belongs to before touching it
  (`js/host/canvas/*`, `js/world/*`, `js/panes/*` are shared or canvas; `js/defaults/wiring/*`,
  `js/defaults/presets/*.json`, `js/layout/*` are shell; `js/app/*` is shared pure code).
  A change to the shell never changes the canvas page, and vice versa.
- **A guard is not a wire.** `if (dst && dst.in.stats) wire(...)` around a port that
  exists nowhere silently does nothing — and a commit message that describes it as a wire
  is a false claim. Check `p._ins`, `PORT_SRC` and `window.__wire.wires()` before claiming
  delivery, and never describe a wire the code cannot make.
- **The corpus is the authority.** The engine knows zero math; declaring beats importing;
  a corpus that uses an undeclared glyph fails by name.
- Verify a claim by re-deriving it from the tree — a doc claim is checked against source,
  not by rereading one's own prose.