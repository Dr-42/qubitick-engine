use qubitick_model::{AtomicComposite, BinderKind, Expr, Mods, EQ_SYM};
/// Render an expression to Lean surface text.
///
/// `lean_name` maps a `SymbolId` to its declaration's Lean name (e.g. `Delta`).
pub fn render(e: &Expr, lean_name: &impl Fn(u32) -> String) -> String {
    render_node(e, lean_name, &|_| None)
}

/// A glyph that appears as a COMPLETE BARE TERM may name the ascription that
/// pins its carrier; `None` renders the glyph bare, as `render` always did.
pub type Pin<'a> = &'a dyn Fn(u32) -> Option<String>;

/// Render with a pin.
///
/// Why it exists: every field of the ground is declared polymorphic
/// (`{α : Sort 1} → α → α`), so a BARE occurrence has nothing to solve `α` from
/// and Lean answers "don't know how to synthesize implicit argument `α`".
/// Ascribing the carrier at the occurrence fixes it, and the ascription is
/// ARITY-FREE: `(f : Prop)` forces `α := Prop` whatever the field's arity,
/// because the ascription is checked against the INSTANTIATED type rather than
/// against the uninstantiated scheme.
///
/// The pin is consulted for an `Expr::Sym` with no modifiers ONLY. That excludes
/// the two positions where a glyph is not a value: an application HEAD
/// (`R.div a b`; ascribing the head would put a function where Lean wants a
/// constant) and a BINDER TYPE (`∀ (x : R.tau)`; there the glyph IS the carrier,
/// which the sort resolver already answers, and an ascription would put a term
/// where a type belongs).
pub fn render_pinned(e: &Expr, lean_name: &impl Fn(u32) -> String, pin: Pin<'_>) -> String {
    render_node(e, lean_name, pin)
}

/// Render a BINDER TYPE.
///
/// Every field of the ground is polymorphic (`{α : Sort 1} → α → α`), so an
/// applied field in binder position (`\forall X : \mathrm{End}(H)`) denotes a
/// value of a `Sort 1` carrier rather than a type, and Lean rejects the binder
/// (`has sort Prop but is expected to have type Prop of sort Type`). The corpus
/// is written against ONE carrier — the same reading `resolver_with_sorts`
/// gives a sort glyph — so a binder type renders as `Prop` unless it is a real
/// inductive the ground names (a formation), which must keep its own name for a
/// recursor over it to reduce.
fn binder_type(ty: &Expr, lean_name: &impl Fn(u32) -> String) -> String {
    match ty {
        // A formation the ground declares IS the carrier; keep it.
        Expr::Sym(ac) => render_atomic(ac, lean_name, &|_| None),
        // An application of a ground field denotes a VALUE, not a type.
        Expr::Apply(_, _) => "Prop".to_string(),
        _ => render_node(ty, lean_name, &|_| None),
    }
}

/// A bound variable's Lean spelling. A corpus binder can name its OWN glyphs
/// (`\forall \rho : \mathcal D_1(...)`, `\exists! \sup S \in \mathbb R`); the
/// tex is not a Lean identifier (`\`, `{`, `}` are invalid tokens there), so
/// the LaTeX scaffolding is stripped before the name enters a lambda.
pub fn lean_var(v: &str) -> String {
    // Every character outside a Lean identifier keeps no punctuation: a whole
    // raw STATEMENT can land here (the free-variable wrapper of a statement the
    // corpus could not read), where `(`, `:`, `,` are as fatal as `\` was.
    v.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '\'' { c } else { '_' })
        .collect()
}

fn render_node(e: &Expr, lean_name: &impl Fn(u32) -> String, pin: Pin<'_>) -> String {
    match e {
        Expr::Sym(ac) => render_atomic(ac, lean_name, pin),
        Expr::Var(v) => lean_var(v),
        Expr::Apply(head, args) => {
            if head.primary == EQ_SYM {
                // Equality is the target logic's built-in `=`/Eq, not a corpus
                // symbol. Render it as a left-assoc infix operator.
                return match args.as_slice() {
                    // A CHAINED EQUATION `a = b = c` parses left-associatively, so
                    // it arrives as `Eq (Eq a b) c`. Rendering that literally puts a
                    // PROPOSITION where a term belongs — Lean accepts it only when
                    // the whole statement happens to be Prop-sorted, and then the
                    // axiom asserts `(a = b) = c`, which is not what the corpus
                    // says and is not something any proof could ever establish.
                    // The author means both equalities, so render the chain as
                    // their conjunction. This is the ONLY reading under which the
                    // statement is well-formed at every sort.
                    [Expr::Apply(inner, iargs), r]
                        if inner.primary == EQ_SYM && iargs.len() == 2 =>
                    {
                        format!(
                            "And (Eq {} {}) (Eq {} {})",
                            fmt_arg(&iargs[0], lean_name, pin),
                            fmt_arg(&iargs[1], lean_name, pin),
                            fmt_arg(&iargs[1], lean_name, pin),
                            fmt_arg(r, lean_name, pin)
                        )
                    }
                    [l, r] => format!(
                        "Eq {} {}",
                        fmt_arg(l, lean_name, pin),
                        fmt_arg(r, lean_name, pin)
                    ),
                    _ => "_".to_string(),
                };
            }
            // A ZERO-ARGUMENT APPLY IS A BARE GLYPH, so it pins like a Sym.
            if args.is_empty() {
                return render_atomic(head, lean_name, pin);
            }
            /* THE HEAD OF A REAL APPLICATION PINS TOO, and that is the whole point
             * of the pin reaching the head. Every field of the ground takes its
             * carrier IMPLICITLY, so the carrier has to be written positionally in
             * front of the value arguments — `@R.tick Prop t`, not `R.tick t`. A pin
             * that only reached bare terms left every APPLIED field with an unsolved
             * carrier, which is the majority of the corpus's uses.
             *
             * The pin text is the whole prefix (`@R.tick Prop`), so it is used as the
             * head verbatim and the value arguments follow it.
             */
            /* A HEAD IS NOT PINNED WHEN AN ARGUMENT IS A TUPLE.
             *
             * A ground field takes its carrier implicitly (`{α : Sort 1} → …`), so
             * an applied field normally needs the carrier written positionally:
             * `@R.tick Prop t`. But the corpus also groups related data and passes
             * the group as ONE argument — `\mathcal{F}((G_1, s_1))`,
             * `(G_2, s_2) \circ (G_1, s_1)`, `\mathtt{set}((0,1,2,3))`. That
             * group is a `Prod Prop Prop`, which lives at `Sort 1`, NOT at `Prop`,
             * so a carrier pinned to `Prop` is the wrong carrier and Lean rejects
             * the argument:
             *
             *   Prod.mk BT.G_2 s_2 has type Prod Prop Prop
             *   but is expected to have type Prop
             *
             * With a tuple argument the carrier is fully determined by that
             * argument, so nothing is left unsolved by leaving the head bare, and
             * Lean solves it. The skip is keyed on the ARGUMENT SHAPE, not on a
             * list of field names: a name list would have to be re-measured every
             * time the corpus grouped one more thing. */
            let tuple_arg = args.iter().any(|a| contains_vector(a));
            // The arrow test looks at the SYMBOL, not the rendered head: a ground
            // field that takes a carrier renders as `implies Prop`, and the carried
            // `Prop` must not survive into the infix form. The carrier is dropped
            // because Lean `->` is not a field of any structure.
            let head_sym = lean_name(head.primary); 
            let head_sym = head_sym.strip_prefix("R.").unwrap_or(&head_sym).to_string();
            let head = match pin(head.primary) {
                Some(prefixed)
                    if !tuple_arg
                        && head.mods.l_sup.is_none()
                        && head.mods.r_sup.is_none()
                        && head.mods.l_sub.is_none()
                        && head.mods.r_sub.is_none() =>
                {
                    prefixed
                }
                _ => render_atomic(head, lean_name, &|_| None),
            };
            // A ground field takes its carrier as an EXTRA leading argument, so a
            // rendered `implies` application has three arguments (`implies Prop a b`)
            // where the corpus glyph has two. Drop the carrier and print the infix
            // arrow, which is the same statement and needs no field in scope.
            let arrow_args: &[qubitick_model::Expr] = if is_arrow_name(&head_sym) {
                match args.len() {
                    2 => args.as_slice(),
                    3 => &args[1..],
                    _ => &[],
                }
            } else {
                &[]
            };
            if arrow_args.len() == 2 {
                let dom = fmt_arg(&arrow_args[0], lean_name, pin);
                let cod = fmt_arg(&arrow_args[1], lean_name, pin);
                format!("{dom} -> {cod}")
            } else {
                let args = args
                    .iter()
                    .map(|a| fmt_arg(a, lean_name, pin))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("{head} {args}")
            }
        }
        Expr::Bracket(id, args) => {
            let name = lean_name(*id);
            let args = args
                .iter()
                .map(|a| fmt_arg(a, lean_name, pin))
                .collect::<Vec<_>>()
                .join(", ");
            if name.is_empty() {
                format!("({args})")
            } else {
                format!("{name} ⟨{args}⟩")
            }
        }
        Expr::Binder(kind, binders, body) => match kind {
            // Exists is not a binder in Lean: it is HL's `Exists` applied to a lambda
            // (Document 5 §7.1). Multiple binder groups nest the lambdas.
            BinderKind::Exists => {
                /* ONE `Exists` PER BOUND VARIABLE.
                 *
                 * `exists \rho_0 \rho_\pi : D_1(H), p(\rho_0) = 0 \wedge p(\rho_\pi) = 1`
                 * binds TWO variables. Emitting one `Exists` around two lambdas gave
                 *
                 *   Exists (fun _rho_0 : Prop => (fun _rho__pi : Prop => body))
                 *
                 * whose argument has type `Prop → Prop` — `Exists` takes a
                 * `Prop → Prop`, so Lean rejected the statement with `Type mismatch:
                 * ... has type Prop → Prop but is expected to have type Prop`.
                 * Nesting the quantifier is the only reading that types: each
                 * variable gets its own `Exists (fun v : ty => ...)`. */
                let mut out = String::new();
                for b in binders {
                    for v in &b.vars {
                        // A binder TYPE is a type, never a pinned value.
                        let ty = binder_type(&b.ty, lean_name);
                        out.push_str(&format!("Exists (fun {} : {ty} => ", lean_var(v)));
                    }
                }
                out.push_str(&render_node(body, lean_name, pin));
                out.push_str(&")".repeat(binders.iter().map(|b| b.vars.len()).sum()));
                out
            }
            _ => {
                let mut acc = String::new();
                for b in binders {
                    // A binder TYPE is a type, never a pinned value.
                    let ty = binder_type(&b.ty, lean_name);
                    for v in &b.vars {
                        acc.push_str(&binder_prefix(*kind, &lean_var(v), &ty));
                    }
                }
                acc.push_str(&render_node(body, lean_name, pin));
                acc
            }
        }
        Expr::Recursor(scrut, cases) => {
            let scrut = fmt_arg(scrut, lean_name, pin);
            let mut out = format!("match {scrut} with");
            for (p, body) in cases {
                let pat = p.binders.join(" ");
                if pat.is_empty() {
                    out.push_str(&format!(" | _ => {}", fmt_arg(body, lean_name, pin)));
                } else {
                    out.push_str(&format!(" | {pat} => {}", fmt_arg(body, lean_name, pin)));
                }
            }
            format!("{out} end")
        }
        Expr::Matrix(rows) => {
            let inner = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|c| render_node(c, lean_name, pin))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .collect::<Vec<_>>()
                .join("; ");
            format!("![{inner}]")
        }
        Expr::Vector(els) => {
            // A LEAN PARENTHESIZED TUPLE, never `[a, b]`: a `[` right after a
            // term is Lean's OPTIONAL-ARGUMENT (instance) syntax, so `f [a, b]`
            // refuses to parse ("unexpected token '['; expected ')', ',' or
            // ':'") — measured on T.BT.0.2's `(\tau, \tau_0, ^+, \le) \cong
            // (\mathbb{N}, 0, +1, \le)` and T.BT.1.4's pair applications.
            let inner = els
                .iter()
                .map(|e| fmt_arg(e, lean_name, pin))
                .collect::<Vec<_>>()
                .join(", ");
            format!("({inner})")
        }

        Expr::Set(els) => {
            let inner = els
                .iter()
                .map(|e| fmt_arg(e, lean_name, pin))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{inner}}}")
        }
    }
}

fn binder_prefix(kind: BinderKind, name: &str, ty: &str) -> String {
    match kind {
        BinderKind::Forall => format!("∀ ({name} : {ty}), "),
        BinderKind::Lambda => format!("fun {name} : {ty} => "),
        // Integral/Limit are not yet in the corpus (Document 5 §7.1, §7.4);
        // keep an ASCII placeholder so the renderer stays total.
        BinderKind::Integral => format!("int {name} : {ty}, "),
        BinderKind::Limit => format!("lim {name} : {ty}, "),
        BinderKind::Exists => String::new(), // handled by the Expr::Binder arm
    }
}

/// Does this expression contain a tuple literal at any depth?
///
/// A tuple is `Expr::Vector` and renders as a Lean `(a, b)`, whose type is a
/// `Prod` at `Sort 1` — not a `Prop`. A ground field whose carrier is pinned to
/// `Prop` cannot take such a group as a value argument, so the renderer asks this
/// before pinning an application head.
fn contains_vector(e: &Expr) -> bool {
    match e {
        Expr::Vector(_) => true,
        Expr::Apply(_, args) | Expr::Bracket(_, args) | Expr::Set(args) => {
            args.iter().any(contains_vector)
        }
        Expr::Binder(_, _, body) => contains_vector(body),
        Expr::Recursor(scrut, arms) => {
            contains_vector(scrut) || arms.iter().any(|(_, b)| contains_vector(b))
        }
        Expr::Matrix(rows) => rows.iter().flatten().any(contains_vector),
        Expr::Sym(_) | Expr::Var(_) => false,
    }
}

fn fmt_arg(e: &Expr, lean_name: &impl Fn(u32) -> String, pin: Pin<'_>) -> String {
    let s = render_node(e, lean_name, pin);
    if is_composite(e) {
        format!("({s})")
    } else {
        s
    }
}

fn is_composite(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Apply(_, _)
            | Expr::Bracket(_, _)
            | Expr::Binder(_, _, _)
            | Expr::Recursor(_, _)
            | Expr::Matrix(_)
    )
}

/// Whether a rendered head name denotes the type arrow.
fn is_arrow_name(name: &str) -> bool {
    // `implies` is here for the GROUND CLASS FIELDS: a corpus axiom may state a
    // CONDITIONAL (`e != e_p \\implies e ∩ e_p = empty`, A.1), and a class field
    // asserts that conditional itself. Rendering it as the corpus connective
    // would emit a bare `implies` application with no such field in scope; a Lean
    // `->` is the same statement and needs no name. The rewrite TABLE still sees
    // the corpus glyph, because this only changes how a term prints.
    matches!(
        name,
        "to" | "rightarrow" | "longrightarrow" | "arrow" | "implies"
    )
}
fn render_atomic(ac: &AtomicComposite, lean_name: &impl Fn(u32) -> String, pin: Pin<'_>) -> String {
    let mods = render_mods(&ac.mods, lean_name);
    if mods.is_empty() {
        // A bare glyph with no modifiers IS a complete term here, so this is the
        // one place the pin applies.
        if let Some(ascribed) = pin(ac.primary) {
            return ascribed;
        }
    }
    let base = lean_name(ac.primary);
    if mods.is_empty() {
        base
    } else {
        format!("{base}{mods}")
    }
}

fn render_mods(m: &Mods, lean_name: &impl Fn(u32) -> String) -> String {
    let parts: Vec<String> = [&m.l_sup, &m.r_sup, &m.l_sub, &m.r_sub]
        .into_iter()
        .flatten()
        .map(|ac| render_atomic(ac, lean_name, &|_| None))
        .collect();
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(id: u32) -> String {
        match id {
            1 => "Delta".into(),
            2 => "Cap".into(),
            _ => format!("s{id}"),
        }
    }

    fn sym(id: u32) -> Expr {
        Expr::Sym(AtomicComposite::new(id))
    }

    #[test]
    fn renders_sym() {
        let e = sym(1);
        assert_eq!(render(&e, &name), "Delta");
    }

    #[test]
    fn renders_applications() {
        let e = Expr::Apply(AtomicComposite::new(1), vec![sym(2), Expr::Var("x".into())]);
        assert_eq!(render(&e, &name), "Delta Cap x");
    }

    #[test]
    fn renders_lambda() {
        let e = Expr::Binder(
            BinderKind::Lambda,
            vec![qubitick_model::Binder {
                vars: vec!["x".into()],
                ty: sym(1),
            }],
            Box::new(Expr::Var("x".into())),
        );
        assert_eq!(render(&e, &name), "fun x : Delta => x");
    }

    #[test]
    fn renders_exists_as_lambda_application() {
        // Document 5 §7.1: Exists is HL's `Exists` applied to a lambda, not a binder.
        let e = Expr::Binder(
            BinderKind::Exists,
            vec![qubitick_model::Binder {
                vars: vec!["x".into()],
                ty: sym(1),
            }],
            Box::new(Expr::Var("x".into())),
        );
        assert_eq!(render(&e, &name), "Exists (fun x : Delta => x)");
    }

    #[test]
    fn renders_forall_with_binder_parens() {
        // Document 5 §7.1: Forall uses parenthesized per-variable binders.
        let e = Expr::Binder(
            BinderKind::Forall,
            vec![qubitick_model::Binder {
                vars: vec!["a".into()],
                ty: sym(1),
            }],
            Box::new(Expr::Var("a".into())),
        );
        assert_eq!(render(&e, &name), "∀ (a : Delta), a");
    }

    #[test]
    fn renders_type_arrow_infix_right_assoc() {
        // `\to` head applied to two operands renders as a Lean infix `->`.
        let e = Expr::Apply(
            AtomicComposite::new(9), // arrow symbol (lean name `to`)
            vec![sym(2), Expr::Apply(AtomicComposite::new(9), vec![sym(2), sym(1)])],
        );
        // name(9) must be accepted as an arrow name. 
        let names = |id: u32| match id {
            9 => "to".into(),
            1 => "Delta".into(),
            2 => "Cap".into(),
            _ => format!("s{id}"),
        };
        assert_eq!(render(&e, &names), "Cap -> (Cap -> Delta)");
    }

    #[test]
    fn renders_equality_as_infix_eq() {
        let names = |id: u32| match id {
            1 => "Delta".into(),
            _ => format!("s{id}"),
        };
        let e = Expr::Apply(
            AtomicComposite::new(EQ_SYM),
            vec![Expr::Var("a".into()), Expr::Var("b".into())],
        );
        assert_eq!(render(&e, &names), "Eq a b");
    }

    #[test]
    fn renders_matrix() {
        let e = Expr::Matrix(vec![
            vec![sym(1), sym(2)],
            vec![sym(2), sym(1)],
        ]);
        assert_eq!(render(&e, &name), "![Delta, Cap; Cap, Delta]");
    }
    #[test]
    fn renders_vector() {
        let e = Expr::Vector(vec![sym(1), sym(2), Expr::Var("x".into())]);
        assert_eq!(render(&e, &name), "(Delta, Cap, x)");
    }
    #[test]
    fn renders_set() {
        let e = Expr::Set(vec![sym(1), sym(2)]);
        assert_eq!(render(&e, &name), "{Delta, Cap}");
    }
    #[test]
    fn renders_bracket() {
        let e = Expr::Bracket(2, vec![sym(1)]);
        assert_eq!(render(&e, &name), "Cap ⟨Delta⟩");
    }
}