prelude
import Qubitick.HL
set_option autoImplicit false
namespace Qubitick.HL
section
variable [R : Realisation]
noncomputable def le (t : Prop) (s : Prop) : Prop := Exists (fun u : Prop => Eq (R.plus t u) s)
-- check each element
#check (R.tau : Prop)
#check (R.tau_0 : Prop)
#check (R.tick : Prop → Prop)
#check (le : Prop → Prop → Prop)
-- the tuple
#check (R.tau, R.tau_0, R.tick, le)
end
end Qubitick.HL
