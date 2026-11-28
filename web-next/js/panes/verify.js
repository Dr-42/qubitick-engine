/**
 * panes/verify.js — Verify pane: the corpus build, the file's Lean check, and
 * its axiom footprint, one surface.
 *
 * Three panels, three questions:
 *   VERDICT    did the corpus build, and what failed — the same report the
 *              Diagnostics pane reads (verified N/M, errors, warnings, admitted).
 *   LEAN CHECK what the Lean checker said about the file this pane is wired to
 *              (its `file` port): verified, or the file's own diagnostics.
 *   AXIOMS     what Lean says the file's theorems stand on — the
 *              `qubitick axioms` footprint, now served as GET /api/axioms.
 *
 * In:  `file` (value: a corpus-relative path)   Out: `jump` (event {path,line})
 * Call: `build` (run the corpus build), `axioms` (refresh the footprint)
 */

import { valuePort, eventPort, callPort } from '../core/ports.js';
import { counts as readCounts, diagPath } from '../app/diagnostics.js';
import { displayPath, readRows, summarise } from './diag.js';

const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));

export default {
  kind: 'verify',
  title: 'Verify',
  ports: {
    in: { file: 'value' },
    out: { jump: 'event' },
    call: { build: 'call', axioms: 'call' },
  },
  create(ctx) {
    let el = null;
    let path = '';          // the wired file, corpus-relative
    let footprints = null;  // GET /api/axioms answer
    let axErr = null;
    let axBusy = false;
    let seq = 0;

    const portFile = valuePort('');
    const outJump = eventPort();

    portFile.subscribe((v) => { path = v || ''; loadAxioms(); });

    /* ---------- the axioms footprint ---------------------------------- */
    function loadAxioms() {
      const route = ctx.url && ctx.url('axioms.get');
      if (!route) { axErr = 'no axioms route'; paint(); return; }
      axBusy = true; axErr = null; footprints = null; paint();
      const mine = ++seq;
      fetch(route + '?path=' + encodeURIComponent(path))
        .then((r) => r.json())
        .then((j) => {
          if (mine !== seq) return;
          if (!path) { footprints = null; axBusy = false; paint(); return; }
          footprints = (j && j.footprints) || null;
          axErr = (j && j.error) || (j && !j.footprints ? 'axioms: no footprints in answer' : null);
          axBusy = false; paint();
        })
        .catch((e) => { if (mine !== seq) return; axErr = 'axioms: ' + e.message; axBusy = false; paint(); });
    }

    function callAxioms() {
      if (path) loadAxioms();
      return { ok: true, path };
    }

    /* ---------- the build state (shared with Diagnostics) ------------- */
    const state = () => (ctx.check ? ctx.check() : { busy: false, report: null, error: null, at: 0, took: 0 });

    /* ---------- paint ------------------------------------------------- */
    function paint() {
      if (!el) return;
      const s = state();
      const counts = readCounts(s.report);
      const rows = readRows(s.report);
      const mine = ((s.report && s.report.failures) || [])
        .find((f) => diagPath(f.path) === diagPath(path)) || null;

      el.textContent = '';

      /* 1 · verdict */
      const head = document.createElement('div');
      head.className = 'diag-head';
      const what = document.createElement('span');
      what.innerHTML = summarise({ counts, error: s.error, busy: s.busy });
      const btn = document.createElement('button');
      btn.textContent = s.busy ? 'running…' : 'run build';
      btn.disabled = !!s.busy;
      btn.addEventListener('click', (e) => {
        e.stopPropagation();
        if (ctx.runCheck) ctx.runCheck();
      });
      head.append(what, btn);
      el.appendChild(head);
      if (!counts) {
        const empty = document.createElement('div');
        empty.className = 'diag-empty';
        empty.textContent = 'Run the build to verify the corpus: every file is emitted and Lean-checked, exactly like the CLI.';
        el.appendChild(empty);
      } else {
        const per = document.createElement('div');
        per.className = 'verify-band';
        const cls = (counts.errors ? 'err' : counts.warnings ? 'warn' : 'ok');
        per.innerHTML = '<b class="' + cls + '">' + counts.verified + '/' + counts.files + ' verified</b>'
          + (counts.errors ? ' · <span class="err">' + counts.errors + ' errors</span>' : '')
          + (counts.warnings ? ' · <span class="warn">' + counts.warnings + ' warnings</span>' : '')
          + (counts.admitted ? ' · ' + counts.admitted + ' admitted' : '');
        el.appendChild(per);
        /* 2 · the wired file's own lean-check verdict */
        const fsec = document.createElement('div');
        fsec.className = 'verify-sec';
        fsec.innerHTML = '<h4>Lean check — ' + esc(path || 'no file wired') + '</h4>';
        if (!path) {
          fsec.innerHTML += '<div class="diag-empty">Wire this pane’s <code>file</code> port (e.g. from an editor tile) to see its verdict.</div>';
        } else if (mine && mine.diagnostics && mine.diagnostics.length) {
          for (const d of mine.diagnostics) {
            const r = document.createElement('div');
            r.className = 'diag-row error';
            r.innerHTML = '<span class="sev">✗</span><span class="code">' + esc(d.code || '')
              + '</span> · <span class="msg">' + esc(d.message || '') + '</span>'
              + ((d.hints && d.hints.length) ? '<span class="hint">' + esc(d.hints.join(' · ')) + '</span>' : '');
            r.addEventListener('click', () => {
              outJump.emit({ path: displayPath(mine.path), line: (d.span && d.span.line) || null });
              if (ctx.openFile) ctx.openFile(displayPath(mine.path));
            });
            fsec.appendChild(r);
          }
        } else {
          fsec.innerHTML += '<div class="diag-row ok"><span class="sev">✓</span><span class="msg">verified — Lean accepts the module this file emits.</span></div>';
        }
        el.appendChild(fsec);
      }

      /* 3 · the axiom footprint */
      const asec = document.createElement('div');
      asec.className = 'verify-sec';
      asec.innerHTML = '<h4>Axiom footprint — ' + esc(path || 'no file wired')
        + ' <button class="tiny">refresh</button></h4>';
      const btn2 = asec.querySelector('button.tiny');
      btn2.addEventListener('click', callAxioms);
      if (!path) {
        asec.innerHTML += '<div class="diag-empty">Open a file to read what Lean says its theorems stand on.</div>';
      } else if (axBusy) {
        asec.innerHTML += '<div class="diag-empty">compiling the corpus and reading footprints…</div>';
      } else if (axErr) {
        asec.innerHTML += '<div class="diag-row error"><span class="sev">✗</span><span class="msg">' + esc(axErr) + '</span></div>';
      } else if (!footprints) {
        asec.innerHTML += '<div class="diag-empty">No report yet.</div>';
      } else {
        for (const fp of footprints) {
          const r = document.createElement('div');
          r.className = 'diag-row';
          const ax = (fp.axioms && fp.axioms.length)
            ? fp.axioms.map((a) => esc(a)).join(' · ')
            : '<i>nothing — the ground’s footprint is empty</i>';
          r.innerHTML = '<span class="loc">' + esc(fp.name || '?') + '</span> → ' + ax;
          asec.appendChild(r);
        }
      }
      el.appendChild(asec);
    }

    return {
      mount(host, p) {
        el = document.createElement('div');
        el.className = 'diag';
        host.appendChild(el);
        paint();
        if (p) p.summary = () => { const c = readCounts(state().report); return c ? c.verified + '/' + c.files : 'verify'; };
      },
      unmount() {
        if (el && el.parentNode) el.parentNode.removeChild(el);
        el = null;
      },
      refresh: () => paint(),
      in: { file: portFile },
      out: { jump: outJump },
      call: {
        build: () => { if (ctx.runCheck) ctx.runCheck(); return { ok: true }; },
        axioms: callAxioms,
      },
    };
  },
};