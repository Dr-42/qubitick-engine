prelude
import Qubitick.HL
set_option autoImplicit false
namespace Qubitick.HL
section
variable [R : Realisation]
noncomputable def le (t : Prop) (s : Prop) : Prop := Exists (fun u : Prop => Eq (R.plus t u) s)
-- The current broken signature: 8 args same alpha, returning alpha
-- R.cong : {α : Sort 1} → α → α → α → α → α → α → α → α → α
#check R.cong (R.tau, R.tau_0, R.tick, le) (R.mathbb_N, R.g_0, R.g_1_, le)
end
end Qubitick.HL
