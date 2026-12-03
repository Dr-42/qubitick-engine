prelude
import Qubitick.HL
set_option autoImplicit false
namespace Qubitick.HL
section
variable [R : Realisation]
noncomputable def le (t : Prop) (s : Prop) : Prop := Exists (fun u : Prop => Eq (R.plus t u) s)

-- Option A: two Prop args (tuples as opaque Props - the renderer emits (a,b,c,d) as a term)
axiom congA : Prop → Prop → Prop
#check congA (R.tau, R.tau_0, R.tick, le) (R.mathbb_N, R.g_0, R.g_1_, le)

-- Option B: two args, each polymorphic
axiom congB : {α : Sort 1} → {β : Sort 1} → α → β → Prop
#check congB (R.tau, R.tau_0, R.tick, le) (R.mathbb_N, R.g_0, R.g_1_, le)

-- Option C: 8 independent polymorphic args
axiom congC : {a1:Sort 1}→{a2:Sort 1}→{a3:Sort 1}→{a4:Sort 1}→{b1:Sort 1}→{b2:Sort 1}→{b3:Sort 1}→{b4:Sort 1}→
  a1→a2→a3→a4→b1→b2→b3→b4→Prop
#check congC R.tau R.tau_0 R.tick le R.mathbb_N R.g_0 R.g_1_ le
end
end Qubitick.HL
