package esm

import (
	"math"
	"testing"
)

// The cases where amd64's math.Log, math.Exp, math.Log10 and math.Atan2 were
// not within one step of the correctly rounded value (esm-spec §4.2).
func TestLibmWithinOneUlpWhereTheStandardLibraryIsNot(t *testing.T) {
	cases := []struct {
		name string
		got  float64
		want float64
	}{
		{"log(5e-324)", libmLog(5e-324), -744.4400719213812},
		{"log(1e-310)", libmLog(1e-310), -713.8013788281542},
		{"log10(5e-324)", libmLog10(5e-324), -323.3062153431158},
		{"log10(1e-310)", libmLog10(1e-310), -310},
		{"exp(709.78)", libmExp(709.78), 1.7928227943945155e308},
		{"atan2(-2.9e-124, -8e231)", libmAtan2(-2.9138649815953417e-124, -8.09806370374533e231), -math.Pi},
		{"atan2(+2.9e-124, -8e231)", libmAtan2(2.9138649815953417e-124, -8.09806370374533e231), math.Pi},
	}
	for _, c := range cases {
		if c.got != c.want {
			t.Errorf("%s = %v, want %v", c.name, c.got, c.want)
		}
	}
	for _, x := range []float64{math.NaN(), math.Inf(1), math.Inf(-1), 0, math.Copysign(0, -1), -1} {
		for _, f := range []func(float64) float64{libmLog, libmLog10} {
			want := math.Log(x)
			got := f(x)
			if !(math.IsNaN(got) && math.IsNaN(want)) && got != want {
				t.Errorf("special %v: got %v want %v", x, got, want)
			}
		}
		if got, want := libmExp(x), math.Exp(x); !(math.IsNaN(got) && math.IsNaN(want)) && got != want {
			t.Errorf("exp(%v) = %v, want %v", x, got, want)
		}
	}
}
