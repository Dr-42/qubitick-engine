prelude
import Qubitick.HL
set_option autoImplicit false
namespace Qubitick.HL
section
variable [R : Realisation]
-- ge as nullary (current broken): `∀ (N : R.ge R.g_6)` means ge is a type?
-- ge as applied 2-arg returns Prop?
#check R.ge
#check R.ge_fn
end
end Qubitick.HL
