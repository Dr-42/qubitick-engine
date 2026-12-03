prelude
import Qubitick.HL
set_option autoImplicit false
namespace Qubitick.HL
section
variable [R : Realisation]
noncomputable def le (t : Prop) (s : Prop) : Prop := Exists (fun u : Prop => Eq (R.plus t u) s)
#check (R.tau, R.tau_0, R.tick, le)
-- try with explicit type annotation
def t0 : Prod Prop (Prod Prop (Prod (Prop → Prop) (Prop → Prop → Prop))) := (R.tau, R.tau_0, R.tick, le)
#check t0
end
end Qubitick.HL
