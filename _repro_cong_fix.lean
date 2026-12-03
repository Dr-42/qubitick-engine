prelude
import Qubitick.HL
set_option autoImplicit false
namespace Qubitick.HL
section
variable [R : Realisation]
-- binary heterogeneous cong
axiom cong2 : {α : Sort 1} → {β : Sort 1} → α → β → Prop
noncomputable def le (t : Prop) (s : Prop) : Prop := Exists (fun u : Prop => Eq (R.plus t u) s)
#check cong2 (R.tau, R.tau_0, R.tick, le) (R.mathbb_N, R.g_0, R.g_1_, le)
#check cong2 (R.mathfrak_B_omega R.mathfrak_L) (R.mathtt_set R.mathfrak_u_infty)
end
end Qubitick.HL
