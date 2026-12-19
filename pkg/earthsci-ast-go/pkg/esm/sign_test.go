// esm-spec §4.2 `sign`: a zero returns itself and NaN stays NaN.
package esm

import (
	"math"
	"testing"
)

func TestSignKeepsZeroAndNaN(t *testing.T) {
	negZero := math.Copysign(0, -1)
	if v := ev(t, "sign", negZero); v != 0 || !math.Signbit(v) {
		t.Errorf("sign(-0) = %v, want -0", v)
	}
	if v := ev(t, "sign", 0); v != 0 || math.Signbit(v) {
		t.Errorf("sign(+0) = %v, want +0", v)
	}
	if v := ev(t, "sign", math.NaN()); !math.IsNaN(v) {
		t.Errorf("sign(NaN) = %v, want NaN", v)
	}
	if v := ev(t, "sign", -3); v != -1 {
		t.Errorf("sign(-3) = %v, want -1", v)
	}
}
