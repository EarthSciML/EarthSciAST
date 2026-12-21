using Test
using EarthSciAST
using Unitful

@testset "Units Tests" begin

    @testset "Unit Parsing" begin
        # Test parse_units function

        # Test dimensionless units
        @test EarthSciAST.parse_units("") == Unitful.NoUnits
        @test EarthSciAST.parse_units("dimensionless") == Unitful.NoUnits

        # Test basic units
        units_m = EarthSciAST.parse_units("m")
        @test units_m !== nothing
        @test dimension(units_m) == Unitful.𝐋

        units_s = EarthSciAST.parse_units("s")
        @test units_s !== nothing
        @test dimension(units_s) == Unitful.𝐓

        units_kg = EarthSciAST.parse_units("kg")
        @test units_kg !== nothing
        @test dimension(units_kg) == Unitful.𝐌

        # Test compound units
        units_mps = EarthSciAST.parse_units("m/s")
        @test units_mps !== nothing
        @test dimension(units_mps) == Unitful.𝐋 / Unitful.𝐓

        units_ms2 = EarthSciAST.parse_units("m/s^2")
        @test units_ms2 !== nothing
        @test dimension(units_ms2) == Unitful.𝐋 / Unitful.𝐓^2

        # Test invalid units
        @test EarthSciAST.parse_units("invalid_unit") === nothing
    end

    @testset "ESM-specific units standard" begin
        # docs/units-standard.md: every binding must accept these and agree
        # on dimension semantics so cross-binding documents resolve alike.
        # Mole-fraction family: dimensionless.
        for u in ("mol/mol", "ppm", "ppmv", "ppb", "ppbv", "ppt", "pptv")
            parsed = EarthSciAST.parse_units(u)
            @test parsed !== nothing
            @test dimension(parsed) == dimension(Unitful.NoUnits)
        end

        # `molec` is a dimensionless count atom; composites like `molec/cm^3`
        # carry the dimension. The ESM standard treats `molec/cm^3` as an
        # inverse volume, i.e. dimension `[length]^-3`.
        num_density = EarthSciAST.parse_units("molec/cm^3")
        @test num_density !== nothing
        @test dimension(num_density) == Unitful.𝐋^-3

        # Dobson unit: NOT dimensionless. Areal number density with
        # dimension `[length]^-2`.
        dobson = EarthSciAST.parse_units("Dobson")
        @test dobson !== nothing
        @test dimension(dobson) == Unitful.𝐋^-2
    end

    # -----------------------------------------------------------------------
    # esm-spec §4.8: the cross-binding units contract. The registry (§4.8.1),
    # the grammar (§4.8.2) and the severity rules (§4.8.4) are pinned HERE
    # because the audit's lesson was that unwritten policy is what let five
    # bindings silently diverge.
    # -----------------------------------------------------------------------
    @testset "esm-spec §4.8.1 — the flat unit registry" begin
        P = EarthSciAST.parse_units

        # Every registry symbol resolves. This list is EVERY symbol
        # esm-spec §4.8.1 tabulates, row by row, and it is written from the
        # spec table rather than from `_UNIT_REGISTRY` — a symbol missing here
        # is worse than a symbol missing from the table, because then the table
        # can lose the entry and this test still passes. That is not
        # hypothetical: this list has been found short of `ft`, `short_ton`,
        # `tonne`, `uatm`, `sr`, `%`, `psu`, `molecule` and `inHg`, and while a
        # symbol is missing here a binding may drop it unnoticed.
        for u in (
                "m", "kg", "s", "mol", "K", "A", "cd", "rad",
                "g", "mg", "ug", "ng", "lb", "short_ton", "tonne",
                "dm", "cm", "mm", "um", "nm", "km", "ft", "mi",
                "ms", "us", "ns", "min", "h", "hr", "day", "yr", "year",
                "L", "l", "mL", "gal", "kmol", "mmol", "umol", "nmol", "M",
                "Hz", "N", "mN", "dyn", "Pa", "J", "kJ", "MJ", "cal", "kcal", "W", "kW", "MW",
                "hp",
                "atm", "uatm", "bar", "hPa", "kPa", "mbar", "Torr", "mmHg",
                "inHg", "psi",
                "erg", "BTU", "Wh", "kWh", "C", "V", "Ohm", "F", "T",
                "degC", "degF", "deg", "sr", "%", "psu",
                "ppm", "ppb", "ppt", "ppmv", "ppbv",
                "pptv", "molec", "molecule", "individuals", "vehicles",
                "units", "count", "Dobson", "DU",
                "meter", "meters", "hour", "Celsius", "percent",
                "degree", "degrees",
            )
            @test P(u) !== nothing
        end

        # The US customary family: `ft`, `mi`, `lb`, `hp`, `gal`. Every one is
        # EXACT by definition, and the SCALE is the contract and not merely the
        # dimension — mechanical and metric horsepower share a dimension and
        # are 1.4% apart, as do the US and imperial gallons at 20%, so a
        # dimension-only check passes a binding that picks the wrong one and
        # mis-scales every rate in a MOVES run.
        #
        # Each is asserted against the entry it is DEFINED in terms of, with
        # `==` and not a tolerance, because units.jl now builds each one from
        # that entry: `mi` from `ft`, `short_ton` from `lb`, `hp` from both.
        # An edit to `ft` or `lb` that forgot one of them fails here.
        scale(u, canonical) = Unitful.ustrip(Unitful.uconvert(canonical, 1.0 * P(u)))
        ft = scale("ft", u"m")
        lb = scale("lb", u"kg")
        @test ft == 0.3048
        @test lb == 0.45359237
        @test scale("mi", u"m") == 1609.344
        @test scale("mi", u"m") == 5280 * ft
        @test scale("short_ton", u"kg") == 2000 * lb
        @test scale("hp", u"W") == 745.6998715822702
        @test scale("hp", u"W") == 550 * ft * lb * 9.80665
        # MECHANICAL horsepower, never the metric one (PS, 735.49875 W).
        @test abs(scale("hp", u"W") - 735.49875) > 1
        # The US LIQUID gallon, never the imperial one (4.54609 L).
        @test scale("gal", u"L") == 3.785411784
        @test scale("inHg", u"Pa") == 3386.388640341
        @test scale("inHg", u"Pa") == 25.4 * scale("mmHg", u"Pa")

        # The compounds these entries exist to make spellable. None is a table
        # entry — they fall out of the grammar, which is why the BASE units
        # were added and not the compounds. 1 mi/h is EXACTLY 0.44704 m/s, the
        # constant MOVES's own SQL writes.
        @test scale("mi/h", u"m/s") == 0.44704
        for u in ("g/(hp*h)", "lb/(hp*h)", "g/gal", "g/mi", "kJ/gal")
            @test P(u) !== nothing
        end
        # The deliberate absences, pinned as rejects by
        # tests/conformance/unit_registry. `mph` is a fused spelling of a
        # compound the grammar already builds; `in` and `yd` have no corpus
        # user; `hp-hr` is MOVES's OWN spelling of horsepower-hour and is
        # unparseable because `-` is not an operator (§4.8.2).
        for u in ("mph", "in", "yd", "miles", "hp-hr")
            @test P(u) === nothing
        end

        # `C` is the COULOMB, per SI — never Celsius. Binding it to Celsius
        # injects a temperature dimension into every electromagnetic
        # expression: charge × field would come out kg*m*K/(s^3*A), not a
        # newton. This is the assertion that pins it.
        @test dimension(P("C")) == dimension(u"A*s")
        @test dimension(P("C") * P("V/m")) == dimension(u"N")
        # Celsius has its own unambiguous spellings, and they are temperatures.
        @test dimension(P("degC")) == Unitful.𝚯
        @test dimension(P("°C")) == Unitful.𝚯

        # `h` is the HOUR. In Unitful `u"h"` is PLANCK'S CONSTANT, which is why
        # this registry does not delegate to `uparse`: there `L/h` parses as
        # litre-per-joule-second and makes every pharmacokinetic fixture look
        # dimensionally inconsistent.
        @test dimension(P("h")) == Unitful.𝐓
        @test dimension(P("L/h")) == Unitful.𝐋^3 / Unitful.𝐓

        # Count nouns are dimensionless — they are REAL unit names in the
        # corpus, and since an unresolvable unit is a hard error, omitting them
        # would falsely REJECT well-formed files.
        for u in ("individuals/km^2", "vehicles/km^2", "units/L")
            @test P(u) !== nothing
        end

        # There is deliberately NO SI-prefix mechanism: a prefix rule would
        # accept nonsense and make the legal unit set unbounded across five
        # bindings.
        @test P("kmolec") === nothing
        @test P("nppb") === nothing
    end

    @testset "esm-spec §4.8.2 — the unit-string grammar" begin
        P = EarthSciAST.parse_units

        # Parentheses group a compound denominator. A parser without them reads
        # `J/(mol*K)` as dimensionless and silently disables every check
        # downstream of it.
        @test dimension(P("J/(mol*K)")) == dimension(u"J" / (u"mol" * u"K"))
        @test dimension(P("J/(mol*K)")) != Unitful.NoDims

        # Division is LEFT-associative: "L/mol/s" is L·mol⁻¹·s⁻¹.
        @test dimension(P("L/mol/s")) == dimension(u"L" / u"mol" / u"s")

        # Whitespace between terms is MULTIPLICATION.
        @test dimension(P("ppb^-1 s^-1")) == Unitful.𝐓^-1

        # `**` is the Python/pint spelling of `^`.
        @test dimension(P("Pa*m**3")) == dimension(u"Pa" * u"m"^3)

        # RATIONAL exponents. `1/s^0.5` is the noise intensity of an SDE and is
        # already in the corpus — a grammar restricted to integer exponents
        # cannot express it, and under a hard-error severity that is a FALSE
        # REJECTION of a well-formed file.
        @test dimension(P("1/s^0.5")) == Unitful.𝐓^(-1 // 2)
        @test dimension(P("m^(1/2)")) == Unitful.𝐋^(1 // 2)
        @test dimension(P("m^1.5")) == Unitful.𝐋^(3 // 2)

        # µ/μ normalise to u; °C to degC; Ω to Ohm.
        @test dimension(P("μg/m^3")) == dimension(u"μg" / u"m"^3)
        @test P("μmol/(m^2*s)") !== nothing
        @test dimension(P("Ω")) == dimension(P("Ohm"))

        # SUPERSCRIPT digits and the superscript minus are ordinary
        # earth-science spelling, not exotica: `W/m²`, `cm³`, `m⁻³`.
        @test dimension(P("W/m²")) == dimension(u"W" / u"m"^2)
        @test dimension(P("cm³/molecule/s")) == dimension(u"cm"^3 / u"s")
        @test dimension(P("m²/s")) == dimension(u"m"^2 / u"s")
        @test dimension(P("kg/m³")) == dimension(u"kg" / u"m"^3)

        # MIDDOT (U+00B7) and DOT OPERATOR (U+22C5) are multiplication.
        @test dimension(P("J/(kg·K)")) == dimension(u"J" / (u"kg" * u"K"))
        @test dimension(P("kg⋅m/s")) == dimension(u"kg" * u"m" / u"s")

        # An AFFINE unit composes as its absolute counterpart: `"°C/min"` is a
        # rate, and Unitful refuses arithmetic on °C itself. The offset is
        # deliberately not modelled (§4.8.1) — but a STANDALONE `degC` keeps its
        # identity, which is what makes `units="K"` / `default_units="degC"`
        # catchable.
        @test dimension(P("°C/min")) == Unitful.𝚯 / Unitful.𝐓
        @test dimension(P("K/h")) == Unitful.𝚯 / Unitful.𝐓
        @test P("degC") != P("K")

        # Malformed strings do not parse.
        for bad in ("m/", "m^", "(m", "m)", "m/s2", "not_a_unit", "1/time")
            @test P(bad) === nothing
        end
    end

    @testset "esm-spec §4.8.1 — registry rows the corpus actually uses" begin
        P = EarthSciAST.parse_units
        # Real units that a too-narrow registry would FALSELY REJECT. `psu` and
        # `percent` are dimensionless by definition; `uatm` is the standard unit
        # of seawater pCO2; `molecule` is the long form of `molec`.
        @test dimension(P("%")) == Unitful.NoDims
        @test dimension(P("percent")) == Unitful.NoDims
        @test dimension(P("psu")) == Unitful.NoDims
        @test dimension(P("uatm")) == dimension(u"atm")
        @test dimension(P("molecule")) == Unitful.NoDims
        @test dimension(P("cm^3/(molecule*s)")) == dimension(P("cm^3/(molec*s)"))
        # Long-form aliases.
        @test dimension(P("meters")) == Unitful.𝐋
        @test dimension(P("meter")) == Unitful.𝐋
        @test dimension(P("hour")) == Unitful.𝐓
        @test dimension(P("Celsius")) == Unitful.𝚯
        @test dimension(P("degrees")) == dimension(P("deg"))

        # `Dobson`/`DU` is NOT dimensionless: one DU is a 10 µm column of pure
        # O3 at STP — 2.6867e20 molec/m^2 — and `molec` is a dimensionless
        # count, so the m^-2 is real.
        @test dimension(P("DU")) == Unitful.𝐋^-2
        @test dimension(P("Dobson")) == Unitful.𝐋^-2

        # `d` is deliberately NOT a symbol: a bare `d` reads as a deci- prefix
        # or a differential. The day is spelled `day`.
        @test P("d") === nothing
        @test dimension(P("day")) == Unitful.𝐓
    end

    @testset "esm-spec §4.8.3 — the three-way trig rule" begin
        E = EarthSciAST.ASTExpr
        D = EarthSciAST.get_expression_dimensions
        F = EarthSciAST.expression_unit_findings
        vu = Dict("theta" => "rad", "ratio" => "1", "m" => "kg", "x" => "m", "y" => "m")

        # CIRCULAR: accept an ANGLE or a dimensionless number, return
        # dimensionless. A naive "transcendentals require a dimensionless
        # argument" makes `cos(θ)` illegal under any registry that carries `rad`
        # as an axis — and that rejects lib/solar.esm itself.
        for op in ("sin", "cos", "tan")
            @test isempty(F(OpExpr(op, E[VarExpr("theta")]), vu))       # angle OK
            @test isempty(F(OpExpr(op, E[VarExpr("ratio")]), vu))       # plain number OK
            @test !isempty(F(OpExpr(op, E[VarExpr("m")]), vu))          # sin(kg) still an ERROR
            @test D(OpExpr(op, E[VarExpr("theta")]), vu) == Unitful.NoUnits
        end

        # INVERSE CIRCULAR: take a dimensionless ratio, RETURN an angle. This is
        # what makes `solar_zenith_angle: "rad" = acos(cos_zenith)` check out.
        for op in ("asin", "acos", "atan")
            @test isempty(F(OpExpr(op, E[VarExpr("ratio")]), vu))
            @test !isempty(F(OpExpr(op, E[VarExpr("m")]), vu))
            @test dimension(D(OpExpr(op, E[VarExpr("ratio")]), vu)) == dimension(u"rad")
        end
        # atan2(y, x): operands commensurate, result an angle.
        @test isempty(F(OpExpr("atan2", E[VarExpr("x"), VarExpr("y")]), vu))
        @test !isempty(F(OpExpr("atan2", E[VarExpr("x"), VarExpr("m")]), vu))

        # The STRICT dimensionless-argument set is the remaining transcendentals.
        for op in (
                "ln", "log", "log10", "exp", "sinh", "cosh", "tanh",
                "asinh", "acosh", "atanh", "gamma", "loggamma", "erf", "erfc",
            )
            @test !isempty(F(OpExpr(op, E[VarExpr("m")]), vu))
            @test isempty(F(OpExpr(op, E[VarExpr("ratio")]), vu))
        end
        # An ANGLE is not a licence for the strict set: rad is dimensionless
        # here, so `exp(theta)` is fine, but `exp(kg)` is not — covered above.

        # `sqrt` HALVES a dimension; it is NOT in the transcendental set.
        sq = D(OpExpr("sqrt", E[OpExpr("^", E[VarExpr("x"), IntExpr(2)])]), vu)
        @test sq !== nothing && dimension(sq) == Unitful.𝐋
        @test isempty(F(OpExpr("sqrt", E[VarExpr("m")]), vu))
    end

    @testset "esm-spec §4.8.4 — severity: the four fabrications" begin
        E = EarthSciAST.ASTExpr
        D = EarthSciAST.get_expression_dimensions
        var_units = Dict("y" => "kg", "x" => "m", "alpha" => "", "t" => "s")

        # FABRICATION 1 — a bare numeric literal is INDETERMINATE, not
        # dimensionless. Reading `0` as dimensionless made `D(y[kg]) = 0` — the
        # ordinary way to hold y constant — look provably inconsistent.
        @test D(NumExpr(0.0), var_units) === nothing
        eq = Equation(OpExpr("D", E[VarExpr("y")]; wrt = "t"), NumExpr(0.0))
        @test isempty(EarthSciAST.equation_unit_findings(eq, Dict("y" => "kg")))

        # ...a literal in ADDITIVE position is dimension-NEUTRAL (it adopts its
        # sibling's unit)...
        tk = D(OpExpr("-", E[VarExpr("x"), NumExpr(273.15)]), var_units)
        @test tk !== nothing && dimension(tk) == Unitful.𝐋

        # ...but a sum with NO determinable operand is undeterminable, never
        # dimensionless (esm-spec §4.8.3, §4.8.4): for an integer as well as a
        # float literal, in min/max as in +/-, and under a unary `+`.
        for lits in (E[NumExpr(1.0), NumExpr(2.0)], E[IntExpr(1), IntExpr(2)]),
                op in ("+", "-", "min", "max")
            @test D(OpExpr(op, lits), var_units) === nothing
        end
        @test D(OpExpr("+", E[IntExpr(2)]), var_units) === nothing
        @test D(OpExpr("+", E[NumExpr(2.5)]), var_units) === nothing
        @test D(
            OpExpr("*", E[VarExpr("x"), OpExpr("+", E[IntExpr(1), IntExpr(2)])]),
            var_units
        ) === nothing
        @test isempty(
            EarthSciAST.equation_unit_findings(
                Equation(
                    OpExpr("D", E[VarExpr("x")]; wrt = "t"),
                    OpExpr("+", E[IntExpr(1), IntExpr(2)])
                ), var_units
            )
        )
        # A unary `+` carries its operand's unit, exactly as a unary `-` does.
        px = D(OpExpr("+", E[VarExpr("x")]), var_units)
        @test px !== nothing && dimension(px) == Unitful.𝐋

        # A sum whose operands are partly undeterminable has the unit of the
        # determinable ones: `x + 0.5*x` is a length, so it cannot be the rate of
        # change of a mass (`D(y)` with y in kg), and its exp is a provable
        # mismatch too.
        half_x = OpExpr("*", E[NumExpr(0.5), VarExpr("x")])
        for op in ("+", "-", "min", "max")
            d = D(OpExpr(op, E[VarExpr("x"), half_x]), var_units)
            @test d !== nothing && dimension(d) == Unitful.𝐋
            @test !isempty(
                EarthSciAST.equation_unit_findings(
                    Equation(
                        OpExpr("D", E[VarExpr("y")]; wrt = "t"),
                        OpExpr(op, E[VarExpr("x"), half_x])
                    ), var_units
                )
            )
        end
        @test !isempty(
            EarthSciAST.expression_unit_findings(
                OpExpr("exp", E[OpExpr("+", E[VarExpr("x"), half_x])]), var_units
            )
        )

        # `ifelse` treats its two branches the same way: the determinable branch
        # gives the unit, whichever it is; no determinable branch leaves it
        # undeterminable; two known branches must still agree. The condition is
        # checked for findings inside it but does not enter the unit.
        cond = OpExpr(">", E[VarExpr("x"), IntExpr(0)])
        for branches in (
                E[VarExpr("x"), half_x], E[half_x, VarExpr("x")],
                E[IntExpr(2), VarExpr("x")],
            )
            d = D(OpExpr("ifelse", E[cond, branches...]), var_units)
            @test d !== nothing && dimension(d) == Unitful.𝐋
        end
        @test D(OpExpr("ifelse", E[cond, IntExpr(1), NumExpr(2.0)]), var_units) === nothing
        @test !isempty(
            EarthSciAST.equation_unit_findings(
                Equation(
                    OpExpr("D", E[VarExpr("y")]; wrt = "t"),
                    OpExpr("ifelse", E[cond, VarExpr("x"), half_x])
                ), var_units
            )
        )
        @test !isempty(
            EarthSciAST.expression_unit_findings(
                OpExpr("ifelse", E[cond, VarExpr("x"), VarExpr("y")]), var_units
            )
        )
        @test !isempty(
            EarthSciAST.expression_unit_findings(
                OpExpr(
                    "ifelse", E[
                        OpExpr(">", E[VarExpr("x"), VarExpr("y")]),
                        VarExpr("x"), VarExpr("x"),
                    ]
                ), var_units
            )
        )

        # A comparison skips an undeterminable operand and is dimensionless
        # whatever its operands are; `and`/`or`/`not` place no requirement on
        # their operands' units but report a mismatch inside one.
        @test D(OpExpr(">", E[VarExpr("x"), half_x]), var_units) == Unitful.NoUnits
        @test D(OpExpr(">", E[IntExpr(1), IntExpr(2)]), var_units) == Unitful.NoUnits
        @test isempty(
            EarthSciAST.expression_unit_findings(
                OpExpr(">", E[VarExpr("x"), half_x]), var_units
            )
        )
        @test D(OpExpr("and", E[VarExpr("x"), VarExpr("y")]), var_units) == Unitful.NoUnits
        @test isempty(
            EarthSciAST.expression_unit_findings(
                OpExpr("and", E[VarExpr("x"), VarExpr("y")]), var_units
            )
        )
        mismatch = OpExpr(">", E[VarExpr("x"), VarExpr("y")])
        for e in (
                OpExpr("not", E[mismatch]), OpExpr("and", E[mismatch, cond]),
                OpExpr("or", E[cond, mismatch]),
            )
            @test !isempty(EarthSciAST.expression_unit_findings(e, var_units))
        end

        # A unary negation of a literal counts as a literal (esm-spec §4.8.3):
        # `x + -(273.15)` adopts x's unit exactly as `x + -273.15` does, at any
        # depth of negation, for an integer as well as a float, and in min/max.
        neg(e) = OpExpr("-", E[e])
        for lit in (NumExpr(273.15), IntExpr(273), neg(NumExpr(273.15))), op in ("+", "-", "min")
            d = D(OpExpr(op, E[VarExpr("x"), neg(lit)]), var_units)
            @test d !== nothing && dimension(d) == Unitful.𝐋
            @test isempty(
                EarthSciAST.expression_unit_findings(
                    OpExpr(op, E[VarExpr("x"), neg(lit)]), var_units
                )
            )
        end
        # Anywhere else a negation carries its operand's dimension, so a negated
        # literal is as indeterminate as a bare one...
        @test D(neg(NumExpr(1.0)), var_units) === nothing
        @test D(OpExpr("+", E[neg(NumExpr(1.0)), neg(IntExpr(2))]), var_units) === nothing
        @test D(OpExpr("*", E[neg(NumExpr(2.0)), VarExpr("x")]), var_units) === nothing
        @test isempty(
            EarthSciAST.equation_unit_findings(
                Equation(VarExpr("y"), neg(NumExpr(1.0))), Dict("y" => "kg")
            )
        )
        # ...and a negated DECLARED quantity is still checked.
        @test !isempty(
            EarthSciAST.expression_unit_findings(
                OpExpr("+", E[VarExpr("x"), neg(VarExpr("y"))]), var_units
            )
        )

        # FABRICATION 2 — a product with an INDETERMINATE factor is
        # indeterminate, not the product of the factors it could resolve.
        @test D(OpExpr("*", E[VarExpr("x"), NumExpr(1.23)]), var_units) === nothing
        @test D(OpExpr("*", E[VarExpr("x"), VarExpr("undeclared")]), var_units) === nothing

        # FABRICATION 3 — a derivative w.r.t. an UNDECLARED `t` is
        # indeterminate. Defaulting to seconds manufactures `1/s` against `1`
        # in every nondimensionalized model.
        @test D(OpExpr("D", E[VarExpr("y")]; wrt = "t"), Dict("y" => "kg")) === nothing
        # When `t` IS declared, the derivative is determinable.
        dy = D(OpExpr("D", E[VarExpr("y")]; wrt = "t"), Dict("y" => "kg", "t" => "s"))
        @test dy !== nothing && dimension(dy) == Unitful.𝐌 / Unitful.𝐓

        # FABRICATION 4 — a SYMBOLIC exponent is indeterminate on a dimensional
        # base (the result depends on alpha's runtime value); a LITERAL one is
        # determinable, which is what makes `^` computable at all.
        @test D(OpExpr("^", E[VarExpr("x"), VarExpr("alpha")]), var_units) === nothing
        x2 = D(OpExpr("^", E[VarExpr("x"), IntExpr(2)]), var_units)
        @test x2 !== nothing && dimension(x2) == Unitful.𝐋^2
        # A dimensionless base stays dimensionless under any exponent.
        @test D(OpExpr("^", E[VarExpr("alpha"), VarExpr("alpha")]), var_units) == Unitful.NoUnits
    end

    @testset "esm-spec §4.8.3/§4.8.4 — provable errors stay hard" begin
        E = EarthSciAST.ASTExpr
        F = EarthSciAST.expression_unit_findings
        var_units = Dict("x" => "m", "z" => "kg", "V" => "m^3", "V0" => "m^3")

        # A transcendental on a DIMENSIONAL argument is a provable mismatch —
        # not a warning, and not a silent pass. The physics is always written
        # against a reference: n*R*log(V/V0), never log(V).
        @test !isempty(F(OpExpr("log", E[VarExpr("V")]), var_units))
        @test isempty(
            F(
                OpExpr(
                    "log",
                    E[OpExpr("/", E[VarExpr("V"), VarExpr("V0")])]
                ), var_units
            )
        )
        @test !isempty(F(OpExpr("exp", E[VarExpr("z")]), var_units))

        # ...and it stays one under a product whose OTHER factor is
        # undeterminable (a bare literal, an undeclared name). The product's
        # unit is unknown, but every factor is still walked: `1000 * exp(z)`
        # was accepted because the walk stopped at the literal. The same holds
        # for every transcendental and every place the product can sit.
        scaled(f) = OpExpr("*", E[NumExpr(1000.0), f])
        for op in ("exp", "log", "log10", "sin", "cos", "tanh", "asin", "atan")
            @test !isempty(F(scaled(OpExpr(op, E[VarExpr("z")])), var_units))
        end
        exp_z = OpExpr("exp", E[VarExpr("z")])
        for wrapped in (
                OpExpr("*", E[NumExpr(2.0), VarExpr("x"), exp_z]),
                OpExpr("*", E[VarExpr("undeclared"), exp_z]),
                OpExpr("*", E[NumExpr(2.0), scaled(exp_z)]),
                OpExpr("+", E[VarExpr("x"), scaled(exp_z)]),
                OpExpr("/", E[scaled(exp_z), NumExpr(3.0)]),
                OpExpr("^", E[scaled(exp_z), NumExpr(2.0)]),
                OpExpr("^", E[VarExpr("x"), scaled(exp_z)]),
                OpExpr("sign", E[exp_z]),
                OpExpr("sign", E[scaled(exp_z)]),
            )
            @test !isempty(F(wrapped, var_units))
        end
        # A dimensionless argument under the same product is still fine.
        @test isempty(F(scaled(OpExpr("log", E[OpExpr("/", E[VarExpr("V"), VarExpr("V0")])])), var_units))

        # Adding metres to kilograms; a dimensional exponent.
        @test !isempty(F(OpExpr("+", E[VarExpr("x"), VarExpr("z")]), var_units))
        @test !isempty(F(OpExpr("^", E[VarExpr("x"), VarExpr("z")]), var_units))

        # An op with NO dimensional rule is UNDETERMINABLE — never
        # dimensionless. Reporting it as dimensionless would poison every
        # equation containing a structural op.
        # (An `faq` with no `expr` is undeterminable too; `index` is typed, see
        # "Array operators carry a unit".)
        for op in ("faq",)
            @test EarthSciAST.get_expression_dimensions(
                OpExpr(op, E[VarExpr("x")]), var_units
            ) === nothing
            @test isempty(F(OpExpr(op, E[VarExpr("x")]), var_units))
        end
    end

    @testset "Expression Dimensions" begin
        # Test get_expression_dimensions function

        # Create test variables with units
        var_units = Dict(
            "x" => "m",
            "y" => "s",
            "z" => "kg",
            "speed" => "m/s",
            "area" => "m^2"
        )

        # A bare numeric literal is INDETERMINATE, not dimensionless (esm-spec
        # §4.8.4). Nothing in the AST says whether `5.0` is a pure number or a
        # rate constant carrying implicit units; under a hard-error severity,
        # guessing "dimensionless" manufactures false mismatches — `D(y) = 0`
        # with y in kg is the ordinary way to hold y constant, not an error.
        num_expr = NumExpr(5.0)
        dims = EarthSciAST.get_expression_dimensions(num_expr, var_units)
        @test dims === nothing

        # Test VarExpr
        var_expr_x = VarExpr("x")
        dims_x = EarthSciAST.get_expression_dimensions(var_expr_x, var_units)
        @test dims_x !== nothing
        @test dimension(dims_x) == Unitful.𝐋

        var_expr_speed = VarExpr("speed")
        dims_speed = EarthSciAST.get_expression_dimensions(var_expr_speed, var_units)
        @test dims_speed !== nothing
        @test dimension(dims_speed) == Unitful.𝐋 / Unitful.𝐓

        # Unknown variable: dimensions are UNKNOWN (nothing), not assumed
        # dimensionless — nothing propagates so callers skip rather than warn.
        var_expr_unknown = VarExpr("unknown")
        dims_unknown = EarthSciAST.get_expression_dimensions(var_expr_unknown, var_units)
        @test dims_unknown === nothing

        # Test basic OpExpr (multiplication works better than addition with mixed units)
        mul_expr = OpExpr("*", EarthSciAST.ASTExpr[VarExpr("x"), VarExpr("y")])
        dims_mul = EarthSciAST.get_expression_dimensions(mul_expr, var_units)
        @test dims_mul !== nothing
        @test dimension(dims_mul) == Unitful.𝐋 * Unitful.𝐓
    end

    @testset "Expression Dimensions: extended op coverage" begin
        E = EarthSciAST.ASTExpr
        var_units = Dict("x" => "m", "y" => "m", "z" => "s", "f" => "")

        # min/max: same-dimension args carry the dimension through
        mm = EarthSciAST.get_expression_dimensions(
            OpExpr("max", E[VarExpr("x"), VarExpr("y")]), var_units
        )
        @test mm !== nothing
        @test dimension(mm) == Unitful.𝐋
        # min/max mismatched dimensions -> nothing (with a warning)
        bad = @test_logs (:warn,) match_mode = :any EarthSciAST.get_expression_dimensions(
            OpExpr("min", E[VarExpr("x"), VarExpr("z")]), var_units
        )
        @test bad === nothing

        # ifelse: branch dimensions carry through (condition irrelevant)
        ie = EarthSciAST.get_expression_dimensions(
            OpExpr("ifelse", E[VarExpr("f"), VarExpr("x"), VarExpr("y")]), var_units
        )
        @test ie !== nothing
        @test dimension(ie) == Unitful.𝐋

        # sign strips dimensions
        sg = EarthSciAST.get_expression_dimensions(
            OpExpr("sign", E[VarExpr("x")]), var_units
        )
        @test sg == Unitful.NoUnits
        # sign(x) * x is a length, not an area
        sgx = EarthSciAST.get_expression_dimensions(
            OpExpr("*", E[OpExpr("sign", E[VarExpr("x")]), VarExpr("x")]), var_units
        )
        @test sgx !== nothing
        @test dimension(sgx) == Unitful.𝐋

        # abs preserves dimensions
        ab = EarthSciAST.get_expression_dimensions(
            OpExpr("abs", E[VarExpr("x")]), var_units
        )
        @test ab !== nothing
        @test dimension(ab) == Unitful.𝐋

        # log10 / tanh: dimensionless in, dimensionless out
        for op in ("log10", "tanh")
            r = EarthSciAST.get_expression_dimensions(
                OpExpr(op, E[VarExpr("f")]), var_units
            )
            @test r == Unitful.NoUnits
        end

        # An op with no dimensional rule degrades silently to nothing
        unk = EarthSciAST.get_expression_dimensions(
            OpExpr("some_unknown_op", E[VarExpr("x")]), var_units
        )
        @test unk === nothing
    end

    @testset "Equation Validation" begin
        # Test validate_equation_dimensions function

        var_units = Dict(
            "x" => "m",
            "t" => "s",
            "v" => "m/s"
        )

        # Test valid equation: dx/dt = v (velocity)
        lhs = OpExpr("D", EarthSciAST.ASTExpr[VarExpr("x")], wrt = "t")
        rhs = VarExpr("v")
        valid_eq = Equation(lhs, rhs)

        @test EarthSciAST.validate_equation_dimensions(valid_eq, var_units) == true

        # Test invalid equation: dx/dt = x (wrong dimensions)
        invalid_rhs = VarExpr("x")  # m, but dx/dt should be m/s
        invalid_eq = Equation(lhs, invalid_rhs)

        @test EarthSciAST.validate_equation_dimensions(invalid_eq, var_units) == false
    end

    @testset "Model Validation" begin
        # Test validate_model_dimensions function

        # Create a simple model with consistent units
        variables = Dict(
            "x" => ModelVariable(UnknownVariable, units = "m", default = 0.0),
            "v" => ModelVariable(ParameterVariable, units = "m/s", default = 1.0)
        )

        equations = [
            Equation(
                OpExpr("D", EarthSciAST.ASTExpr[VarExpr("x")], wrt = "t"),
                VarExpr("v")
            ),
        ]

        # Check the Model constructor signature
        model = Model(
            variables,
            equations
        )

        # Should validate correctly
        result = EarthSciAST.validate_model_dimensions(model)
        @test result isa Bool  # Just test that it returns a boolean without error
    end

    @testset "Reaction System Dimension Validation (delegates to §7.4 rule)" begin
        # Mirrors validate_reaction_rate_units: a second-order reaction with a
        # first-order rate constant fails; the fixed one passes.
        SE = EarthSciAST.StoichiometryEntry
        species = [
            Species("A"; units = "mol/L", default = 1.0),
            Species("B"; units = "mol/L", default = 1.0),
            Species("C"; units = "mol/L", default = 0.0),
        ]
        rxn = Reaction("R1", [SE("A", 1), SE("B", 1)], [SE("C", 1)], VarExpr("k"))

        bad = ReactionSystem(species, [rxn]; parameters = [Parameter("k", 0.1; units = "1/s")])
        result_bad = @test_logs (:warn,) match_mode = :any EarthSciAST.validate_reaction_system_dimensions(bad)
        @test result_bad == false

        good = ReactionSystem(species, [rxn]; parameters = [Parameter("k", 0.1; units = "L/(mol*s)")])
        @test EarthSciAST.validate_reaction_system_dimensions(good) == true

        # A scoped rate constant has its target's units: relative to the
        # system's own subsystems, then through a top-level component.
        V = EarthSciAST.validate_reaction_rate_units
        md = EarthSciAST.Metadata("scoped-rate")
        rates(u) = ReactionSystem(
            Species[], Reaction[];
            parameters = [Parameter("k", 0.1; units = u)]
        )
        scoped_rxn = Reaction("R1", [SE("A", 1), SE("B", 1)], [SE("C", 1)], VarExpr("Rates.k"))
        rel(u) = ReactionSystem(species, [scoped_rxn]; subsystems = Dict("Rates" => rates(u)))
        @test length(V(rel("1/s"), "/rs")) == 1
        @test isempty(V(rel("L/(mol*s)"), "/rs"))
        top = ReactionSystem(species, [scoped_rxn])
        for (u, n) in (("1/s", 1), ("L/(mol*s)", 0))
            file = EarthSciAST.EsmFile(
                "0.1.0", md;
                reaction_systems = Dict("Chem" => top, "Rates" => rates(u))
            )
            @test length(V(top, "/rs"; file = file)) == n
            @test length(V(top, "/rs"; toplevel = EarthSciAST._toplevel_scoped_units(file))) == n
            @test count(
                e -> e.path == "/reaction_systems/Chem/reactions/0",
                EarthSciAST.validate_structural(file)
            ) == n
        end
        @test isempty(V(top, "/rs"))   # no document: unknown, skipped
        # A relative member with no units shadows the top-level one: skipped.
        file = EarthSciAST.EsmFile(
            "0.1.0", md;
            reaction_systems = Dict("Chem" => rel(nothing), "Rates" => rates("1/s"))
        )
        @test isempty(V(rel(nothing), "/rs"; file = file))
    end

    @testset "File Validation" begin
        # Test validate_file_dimensions function

        metadata = Metadata("test_units", description = "Test model for unit validation")
        esm_file = EsmFile("0.1.0", metadata)

        result = EarthSciAST.validate_file_dimensions(esm_file)
        @test result isa Bool
        @test result == true
    end

    @testset "Unit Inference" begin
        # Test infer_variable_units function

        known_units = Dict(
            "t" => "s",
            "v" => "m/s"
        )

        # Simple equation: dx/dt = v, should infer x has units m
        equations = [
            Equation(
                OpExpr("D", EarthSciAST.ASTExpr[VarExpr("x")], wrt = "t"),
                VarExpr("v")
            ),
        ]

        inferred_units = EarthSciAST.infer_variable_units("x", equations, known_units)
        # Just test that it doesn't crash and returns a result
        @test inferred_units isa Union{String, Nothing}
    end

    @testset "Cross-binding units fixtures" begin
        # Wire the canonical units fixtures into the Julia binding so
        # that every binding agrees on what these files mean. These fixtures
        # are deliberately shared across Julia/Python/Rust/TypeScript/Go.
        units_fixtures = [
            "units_conversions.esm",
            "units_dimensional_analysis.esm",
            "units_propagation.esm",
            "units_negated_literal_neutral.esm",
            "units_sum_undeterminable_operands.esm",
            "units_ifelse_undeterminable_branch.esm",
            "units_comparisons_and_connectives.esm",
            "units_sign_dimensionless.esm",
        ]
        fixtures_root = joinpath(@__DIR__, "..", "..", "..", "tests", "valid")

        for fname in units_fixtures
            fpath = joinpath(fixtures_root, fname)
            @testset "$fname" begin
                @test isfile(fpath)
                esm_data = EarthSciAST.load_path(fpath)
                @test esm_data isa EarthSciAST.EsmFile
                @test esm_data.models !== nothing && !isempty(esm_data.models)

                # Run the binding's unit-validation entry point on every
                # model. The call must not throw; the boolean result is
                # captured for visibility but not asserted, because each
                # binding's unit registry has different coverage and the
                # fixtures intentionally exercise the union of registries.
                for (mname, model) in esm_data.models
                    result = EarthSciAST.validate_model_dimensions(model)
                    @test result isa Bool
                end

                # File-level dimension validation must also run cleanly.
                file_result = EarthSciAST.validate_file_dimensions(esm_data)
                @test file_result isa Bool
            end
        end
    end

    # esm-spec §4.8.3 `^`: an exponent is read BY VALUE, and a CONSTANT
    # EXPRESSION over literals folds to the exact rational it denotes.
    @testset "Constant-expression exponents fold" begin
        E = EarthSciAST.ASTExpr
        D = EarthSciAST.get_expression_dimensions
        F = EarthSciAST.expression_unit_findings
        C = EarthSciAST._constant_exponent_value
        cnst(v; units = nothing) = OpExpr("const", E[]; value = v, units = units)
        var_units = Dict(
            "T" => "K", "L" => "m", "P" => "%", "n" => "",
            "alpha" => "", "z" => "kg"
        )
        pow(b, e) = OpExpr("^", E[VarExpr(b), e])

        # The folding itself.
        @test C(OpExpr("/", E[IntExpr(3), IntExpr(2)])) == 3 // 2
        @test C(OpExpr("-", E[IntExpr(1)])) == -1 // 1
        @test C(OpExpr("-", E[IntExpr(5), IntExpr(3), IntExpr(1)])) == 1 // 1
        @test C(
            OpExpr(
                "/", E[
                    OpExpr("+", E[IntExpr(1), IntExpr(2)]),
                    OpExpr("*", E[IntExpr(4), IntExpr(2)]),
                ]
            )
        ) == 3 // 8
        @test C(OpExpr("+", E[NumExpr(0.5)])) == 1 // 2
        @test C(cnst(0.5; units = "1")) == 1 // 2
        @test C(cnst(3)) == 3 // 1
        @test C(cnst(2; units = "dimensionless")) == 2 // 1
        # Not foldable: a scaled or dimensional const, a variable, another op,
        # a division by zero or a 3-operand `/`, an Int overflow.
        @test C(cnst(2; units = "%")) === nothing
        @test C(cnst(2; units = "m")) === nothing
        @test C(VarExpr("alpha")) === nothing
        @test C(OpExpr("+", E[IntExpr(1), VarExpr("alpha")])) === nothing
        @test C(OpExpr("sqrt", E[IntExpr(4)])) === nothing
        @test C(OpExpr("/", E[IntExpr(1), IntExpr(0)])) === nothing
        @test C(OpExpr("/", E[IntExpr(8), IntExpr(2), IntExpr(2)])) === nothing
        @test C(OpExpr("*", E[IntExpr(typemax(Int)), IntExpr(2)])) === nothing

        # A folded exponent raises the base exactly as the literal would.
        @test D(pow("T", OpExpr("/", E[IntExpr(3), IntExpr(2)])), var_units) == u"K"^(3 // 2)
        @test D(pow("T", OpExpr("-", E[IntExpr(1)])), var_units) == u"K"^-1
        @test D(pow("L", OpExpr("-", E[IntExpr(5), IntExpr(3)])), var_units) == u"m"^2
        @test D(pow("L", cnst(0.5; units = "1")), var_units) == u"m"^(1 // 2)
        @test D(pow("L", cnst(3)), var_units) == u"m"^3
        # …and the same for the `pow` alias.
        @test D(
            OpExpr("pow", E[VarExpr("L"), OpExpr("/", E[IntExpr(1), IntExpr(2)])]),
            var_units
        ) == u"m"^(1 // 2)

        # A SYMBOLIC exponent stays undeterminable for a dimensional or scaled
        # base, with no finding — a fitted reaction order is ordinary physics.
        for e in (
                VarExpr("alpha"), OpExpr("+", E[IntExpr(1), VarExpr("alpha")]),
                cnst(2; units = "%"), OpExpr("/", E[IntExpr(1), IntExpr(0)]),
            )
            @test D(pow("L", e), var_units) === nothing
            @test isempty(F(pow("L", e), var_units))
            @test D(pow("P", e), var_units) === nothing
            # A dimensionless scale-1 base stays dimensionless under it.
            @test D(pow("n", e), var_units) == Unitful.NoUnits
        end
        # A DIMENSIONAL const exponent is not folded and is still refused.
        @test any(
            occursin("Exponent must be dimensionless", m)
                for m in F(pow("L", cnst(2; units = "m")), var_units)
        )
        @test !isempty(F(pow("L", VarExpr("z")), var_units))
        # An angle-bearing const exponent is not a number: not folded, refused.
        for u in ("rad", "sr")
            @test C(cnst(2; units = u)) === nothing
            @test C(OpExpr("+", E[IntExpr(1), cnst(2; units = u)])) === nothing
            for base in ("L", "n")
                @test any(
                    occursin("Exponent must be dimensionless", m)
                        for m in F(pow(base, cnst(2; units = u)), var_units)
                )
            end
        end
        @test any(
            occursin("Exponent must be dimensionless", m)
                for m in F(pow("L", VarExpr("ang")), Dict(var_units..., "ang" => "deg"))
        )
    end

    # esm-spec §4.8.3: an faq's `filter` and `expr` body are walked with the
    # ordinary operator rules; the faq's own unit is its body's under the
    # default `reduce` "+".
    @testset "faq filter and body are walked" begin
        E = EarthSciAST.ASTExpr
        D = EarthSciAST.get_expression_dimensions
        F = EarthSciAST.expression_unit_findings
        var_units = Dict("x" => "m", "y" => "m", "z" => "kg")
        faq(; body, filter = nothing) = OpExpr(
            "faq", E[]; expr_body = body, filter = filter,
            output_idx = String[]
        )
        good = faq(
            body = OpExpr("+", E[VarExpr("x"), VarExpr("y")]),
            filter = OpExpr("<=", E[VarExpr("x"), VarExpr("y")])
        )
        @test isempty(F(good, var_units))
        @test D(good, var_units) == u"m"

        bad_filter = faq(body = VarExpr("x"), filter = OpExpr("<=", E[VarExpr("x"), VarExpr("z")]))
        @test length(F(bad_filter, var_units)) == 1
        @test (@test_logs (:warn,) D(bad_filter, var_units)) == u"m"

        bad_body = faq(body = OpExpr("+", E[VarExpr("x"), VarExpr("z")]))
        @test length(F(bad_body, var_units)) == 1

        # A mismatch inside a nested faq is still found.
        @test length(F(OpExpr("*", E[VarExpr("x"), bad_body]), var_units)) == 1
    end

    # esm-spec §4.8.4 (EarthSciAST#414): a scoped reference carries its
    # target's declared units, across a subsystem or a top-level mount.
    @testset "Scoped references carry their target's units" begin
        E = EarthSciAST.ASTExpr
        MV = EarthSciAST.ModelVariable
        U, P = EarthSciAST.UnknownVariable, EarthSciAST.ParameterVariable
        leaf = EarthSciAST.Model(
            Dict("p" => MV(P; units = "kPa", default = 1.0)), EarthSciAST.Equation[];
            subsystems = Dict(
                "inner" => EarthSciAST.Model(
                    Dict("q" => MV(P; units = "m", default = 1.0)), EarthSciAST.Equation[]
                )
            )
        )
        probe(units, rhs) = EarthSciAST.Model(
            Dict("probe" => MV(U; units = units)),
            [EarthSciAST.Equation(VarExpr("probe"), rhs)];
            subsystems = Dict(
                "Sub" => leaf,
                "Pending" => EarthSciAST.SubsystemRef("./missing.esm")
            )
        )
        codes(m; kw...) = [(f.subpath, f.code) for f in EarthSciAST.model_unit_findings(m; kw...)]
        bad = [("variables/probe", EarthSciAST.UNIT_DIMENSION_MISMATCH)]

        # Relative to the model's own subsystems, at any depth.
        @test isempty(codes(probe("kPa", VarExpr("Sub.p"))))
        @test codes(probe("Pa", VarExpr("Sub.p"))) == bad      # scale mismatch
        @test codes(probe("kg", VarExpr("Sub.p"))) == bad      # dimension mismatch
        @test isempty(codes(probe("m", VarExpr("Sub.inner.q"))))
        @test codes(probe("kg", VarExpr("Sub.inner.q"))) == bad
        # An unresolved {ref} subsystem contributes nothing: undeterminable.
        @test isempty(codes(probe("kg", VarExpr("Pending.x"))))

        # Through a top-level component of the document.
        md = EarthSciAST.Metadata("scoped-units")
        top_probe(units, rhs) = EarthSciAST.Model(
            Dict("probe" => MV(U; units = units)), [EarthSciAST.Equation(VarExpr("probe"), rhs)]
        )
        for (units, want) in (("kPa", []), ("Pa", bad), ("kg", bad))
            m = top_probe(units, VarExpr("Leaf.p"))
            file = EarthSciAST.EsmFile("0.1.0", md; models = Dict("Leaf" => leaf, "Probe" => m))
            @test codes(m; file = file) == want
            # Without the document the top-level path is unknown, so no finding.
            @test isempty(codes(m))
        end

        # Precedence: the model's own bare name is never overwritten, and the
        # relative path wins over a same-named top-level path.
        shadow = EarthSciAST.Model(Dict("p" => MV(P; units = "s", default = 1.0)), EarthSciAST.Equation[])
        rel = probe("kPa", VarExpr("Sub.p"))
        file = EarthSciAST.EsmFile("0.1.0", md; models = Dict("Sub" => shadow, "Probe" => rel))
        @test EarthSciAST.scoped_reference_units(file, rel)["Sub.p"] == "kPa"
        @test isempty(codes(rel; file = file))
        own = EarthSciAST.Model(
            Dict("probe" => MV(U; units = "s"), "Sub.p" => MV(P; units = "s", default = 1.0)),
            [EarthSciAST.Equation(VarExpr("probe"), VarExpr("Sub.p"))];
            subsystems = Dict("Sub" => leaf)
        )
        @test isempty(codes(own))

        # The first segment decides (esm-spec §4.6): a dotted name whose head is
        # one of the component's subsystems never falls back to the top-level
        # path it also spells, so `Sub.k` (declared only by the top-level `Sub`)
        # is unknown from `Probe`, and gives no finding.
        top_sub = EarthSciAST.Model(Dict("k" => MV(P; units = "kg", default = 1.0)), EarthSciAST.Equation[])
        no_fallback = probe("m", VarExpr("Sub.k"))
        file = EarthSciAST.EsmFile("0.1.0", md; models = Dict("Sub" => top_sub, "Probe" => no_fallback))
        @test !haskey(EarthSciAST.scoped_reference_units(file, no_fallback), "Sub.k")
        @test isempty(codes(no_fallback; file = file))

        # A relative member with NO units still occupies its dotted name: it
        # shadows the top-level `Sub.p`, and looks up as unknown — no finding.
        bare = EarthSciAST.Model(Dict("p" => MV(P; default = 1.0)), EarthSciAST.Equation[])
        rel_bare = EarthSciAST.Model(
            Dict("probe" => MV(U; units = "m")),
            [EarthSciAST.Equation(VarExpr("probe"), VarExpr("Sub.p"))];
            subsystems = Dict("Sub" => bare)
        )
        kg_sub = EarthSciAST.Model(
            Dict("p" => MV(P; units = "kg", default = 1.0)),
            EarthSciAST.Equation[]
        )
        file = EarthSciAST.EsmFile("0.1.0", md; models = Dict("Sub" => kg_sub, "Probe" => rel_bare))
        @test EarthSciAST.scoped_reference_units(file, rel_bare)["Sub.p"] === nothing
        @test isempty(codes(rel_bare; file = file))
        @test isempty(
            EarthSciAST.validate_model_unit_consistency(
                rel_bare, "/models/Probe";
                file = file
            )
        )
        # ... as does a nested one (`Sub.inner.q` with no units).
        nested = EarthSciAST.Model(
            Dict("probe" => MV(U; units = "m")),
            [EarthSciAST.Equation(VarExpr("probe"), VarExpr("Sub.inner.q"))];
            subsystems = Dict(
                "Sub" => EarthSciAST.Model(
                    Dict{String, EarthSciAST.ModelVariable}(),
                    EarthSciAST.Equation[]; subsystems = Dict(
                        "inner" => EarthSciAST.Model(
                            Dict("q" => MV(P; default = 1.0)), EarthSciAST.Equation[]
                        )
                    )
                )
            )
        )
        kg_inner = EarthSciAST.Model(
            Dict{String, EarthSciAST.ModelVariable}(),
            EarthSciAST.Equation[]; subsystems = Dict(
                "inner" => EarthSciAST.Model(
                    Dict("q" => MV(P; units = "kg", default = 1.0)), EarthSciAST.Equation[]
                )
            )
        )
        file = EarthSciAST.EsmFile("0.1.0", md; models = Dict("Sub" => kg_inner, "Probe" => nested))
        @test isempty(codes(nested; file = file))
        # Without the shadow the top-level unit applies and mismatches.
        plain = top_probe("m", VarExpr("Sub.p"))
        file = EarthSciAST.EsmFile("0.1.0", md; models = Dict("Sub" => kg_sub, "Probe" => plain))
        @test codes(plain; file = file) == bad

        # The document-wide part, built once and passed as `toplevel`, gives
        # exactly the findings `file` does.
        tl = EarthSciAST._toplevel_scoped_units(file)
        @test codes(plain; toplevel = tl) == codes(plain; file = file)
        errs(; kw...) = [
            (e.path, e.message, e.error_type) for e in
                EarthSciAST.validate_model_unit_consistency(plain, "/models/Probe"; kw...)
        ]
        @test length(errs(; file = file)) == 1
        @test errs(; toplevel = tl) == errs(; file = file)

        # A reaction system's species and parameters are reachable too.
        rs = EarthSciAST.ReactionSystem(
            [EarthSciAST.Species("O3"; units = "mol/m^3")],
            EarthSciAST.Reaction[];
            parameters = [EarthSciAST.Parameter("k", 1.0; units = "1/s")]
        )
        m = top_probe("mol/m^3/s", OpExpr("*", E[VarExpr("Chem.k"), VarExpr("Chem.O3")]))
        file = EarthSciAST.EsmFile(
            "0.1.0", md; models = Dict("Probe" => m),
            reaction_systems = Dict("Chem" => rs)
        )
        @test isempty(codes(m; file = file))
        m2 = top_probe("mol/m^3", OpExpr("*", E[VarExpr("Chem.k"), VarExpr("Chem.O3")]))
        file2 = EarthSciAST.EsmFile(
            "0.1.0", md; models = Dict("Probe" => m2),
            reaction_systems = Dict("Chem" => rs)
        )
        @test codes(m2; file = file2) == bad
    end

    # esm-spec §4.8.3 (RULES A1-A6): the checker types the array operators.
    @testset "Array operators carry a unit" begin
        E = EarthSciAST.ASTExpr
        D(e, vu) = EarthSciAST._expr_dimensions!(String[], e, vu)
        F = EarthSciAST.expression_unit_findings
        vu = Dict(
            "x" => "m", "y" => "m", "km" => "km", "z" => "kg", "w" => "1",
            "pct" => "percent", "ang" => "rad", "L" => "cd"
        )
        V = VarExpr
        cnst(v, u) = OpExpr("const", E[]; value = v, units = u)

        # A1 index: the array's unit; the subscripts are not part of it.
        @test D(OpExpr("index", E[V("x"), V("z")]), vu) == u"m"
        @test D(OpExpr("index", E[V("x"), IntExpr(1)]), vu) == u"m"
        @test D(OpExpr("index", E[]), vu) === nothing
        @test D(OpExpr("index", E[V("undeclared"), V("i")]), vu) === nothing
        # Every operand is walked: a mismatch inside a subscript or a shape
        # operand is reported, while the unit is still the source array's.
        bad_sub = OpExpr("+", E[V("x"), V("z")])
        for op in ("index", "reshape", "transpose")
            @test length(F(OpExpr(op, E[V("x"), bad_sub]), vu)) == 1
            @test D(OpExpr(op, E[V("x"), bad_sub]), vu) == u"m"
            # A dimensional subscript is not itself an error.
            @test isempty(F(OpExpr(op, E[V("x"), V("z")]), vu))
        end
        @test length(F(OpExpr("faq", E[bad_sub]; expr_body = V("x"), output_idx = String[]), vu)) == 1
        @test length(F(OpExpr("makearray", E[bad_sub]), vu)) == 1
        @test length(F(OpExpr("broadcast", E[bad_sub]), vu)) == 1
        # ... and is then checked like any other operand.
        @test !isempty(F(OpExpr("+", E[OpExpr("index", E[V("x"), V("i")]), V("z")]), vu))

        # A2 reshape / transpose: args[1]'s unit; no args undeterminable.
        for op in ("reshape", "transpose")
            @test D(OpExpr(op, E[V("z")]), vu) == u"kg"
            @test D(OpExpr(op, E[]), vu) === nothing
        end

        # A3 concat: like an n-ary `+`.
        @test D(OpExpr("concat", E[V("x"), V("y")]; axis = 1), vu) == u"m"
        @test D(OpExpr("concat", E[NumExpr(0.0), V("y")]; axis = 1), vu) == u"m"
        @test D(OpExpr("concat", E[NumExpr(0.0), V("undeclared")]; axis = 1), vu) === nothing
        @test D(OpExpr("concat", E[]; axis = 1), vu) === nothing
        let f = F(OpExpr("concat", E[V("x"), V("z")]; axis = 1), vu)
            @test length(f) == 1 && occursin("'concat'", only(f))
        end
        # Scale, not only dimension: m vs km is a mismatch.
        @test length(F(OpExpr("concat", E[V("x"), V("km")]; axis = 1), vu)) == 1
        @test D(OpExpr("concat", E[V("x"), V("z")]; axis = 1), vu) === nothing

        # A4 makearray: the regions' values agree like `+` operands.
        mk(vals) = OpExpr(
            "makearray", E[]; regions = [[Any[1, 1]] for _ in vals],
            values = E[vals...]
        )
        @test D(mk([cnst(1.0, "cd"), cnst(2.0, "cd")]), vu) == u"cd"
        # A bare-literal region is skipped: the result is the other region's unit.
        @test D(mk([cnst(1.0, "cd"), NumExpr(0.0)]), vu) == u"cd"
        @test isempty(F(mk([cnst(1.0, "cd"), NumExpr(0.0)]), vu))
        @test D(mk([NumExpr(0.0), NumExpr(1.0)]), vu) === nothing
        let f = F(mk([V("x"), V("z")]), vu)
            @test length(f) == 1 && occursin("'makearray' regions must share units", only(f))
        end
        @test length(F(mk([V("x"), V("km")]), vu)) == 1
        # No / empty `values`: undeterminable, never dimensionless.
        @test D(mk(E[]), vu) === nothing
        @test D(OpExpr("makearray", E[]), vu) === nothing

        # A5 broadcast: `{op: fn, args}` under the ordinary rules.
        @test D(OpExpr("broadcast", E[V("x"), V("y")]; fn = "+"), vu) == u"m"
        @test D(OpExpr("broadcast", E[V("x"), V("z")]; fn = "*"), vu) == u"m*kg"
        @test length(F(OpExpr("broadcast", E[V("x"), V("z")]; fn = "+"), vu)) == 1
        @test D(OpExpr("broadcast", E[V("x"), V("y")]), vu) === nothing

        # A6 faq: the unit is decided by its ⊕.
        faq(body; kw...) = OpExpr("faq", E[]; expr_body = body, output_idx = String[], kw...)
        for sr in ("sum_product", "max_product", "min_sum", "max_sum")
            @test D(faq(V("x"); semiring = sr), vu) == u"m"
        end
        for r in ("+", "max", "min")
            @test D(faq(V("z"); reduce = r), vu) == u"kg"
        end
        @test D(faq(V("z")), vu) == u"kg"                     # default reduce "+"
        # reduce "*": the body's unit only for a pure number.
        @test D(faq(V("w"); reduce = "*"), vu) == Unitful.NoUnits
        @test D(faq(V("x"); reduce = "*"), vu) === nothing      # dimensional body
        @test D(faq(V("pct"); reduce = "*"), vu) === nothing    # scaled dimensionless
        @test D(faq(V("ang"); reduce = "*"), vu) === nothing    # an angle
        @test D(faq(NumExpr(2.0); reduce = "*"), vu) === nothing
        # ... and a dimensional body under reduce "*" provokes no finding either.
        @test isempty(F(OpExpr("+", E[faq(V("x"); reduce = "*"), V("z")]), vu))
        # `semiring` supersedes `reduce`.
        @test D(faq(V("x"); semiring = "sum_product", reduce = "*"), vu) == u"m"
        # bool_and_or: dimensionless, whatever the body is.
        @test D(faq(V("x"); semiring = "bool_and_or"), vu) == Unitful.NoUnits
        @test D(faq(OpExpr(">", E[V("L"), V("L")]); semiring = "bool_and_or"), vu) ==
            Unitful.NoUnits
        # Value invention: undeterminable.
        let n = faq(V("x"))
            n.distinct = true
            @test D(n, vu) === nothing
        end
        let n = faq(V("x"))
            n.key = OpExpr("floor", E[V("i")])
            @test D(n, vu) === nothing
        end
        # No `expr`; unknown spellings (`reduce: "or"` is outside the schema's
        # `reduce` enum; boolean or is spelled `semiring: "bool_and_or"`).
        @test D(OpExpr("faq", E[V("x")]; output_idx = String[]), vu) === nothing
        @test D(faq(V("x"); semiring = "log_sum_exp"), vu) === nothing
        @test D(faq(V("x"); reduce = "or"), vu) === nothing
        # The filter and body are still walked under every ⊕.
        bad_filter = OpExpr("<=", E[V("x"), V("z")])
        for kw in ((reduce = "*",), (semiring = "bool_and_or",), (semiring = "sum_product",))
            @test length(F(faq(V("x"); filter = bad_filter, kw...), vu)) == 1
        end
        let n = faq(OpExpr("+", E[V("x"), V("z")]))
            n.distinct = true
            @test length(F(n, vu)) == 1
        end
        # An faq's unit takes part in the enclosing expression.
        @test length(F(OpExpr("+", E[faq(OpExpr("index", E[V("x"), V("i")])), V("z")]), vu)) == 1
    end

    # The angle rewrite reads array operators by the checker's rules.
    @testset "angle rewrite agrees with the checker on array operators" begin
        E = EarthSciAST.ASTExpr
        vu = Dict("lat" => "deg", "r" => "rad")
        N = EarthSciAST._normalize_angle_expr
        idx = OpExpr("index", E[VarExpr("lat"), VarExpr("i")])
        out = N(OpExpr("cos", E[idx]), vu)
        @test out.args[1] isa OpExpr && out.args[1].op == "*"
        @test out.args[1].args[2] isa NumExpr && out.args[1].args[2].value == pi / 180
        # A makearray with a bare-literal region takes its other region's unit.
        mk = OpExpr(
            "makearray", E[]; regions = [[Any[1, 1]], [Any[2, 2]]],
            values = E[VarExpr("lat"), NumExpr(0.0)]
        )
        @test N(OpExpr("sin", E[mk]), vu).args[1].op == "*"
        # reduce "*" over degrees is undeterminable, so nothing is rewritten.
        prod = OpExpr("faq", E[]; expr_body = idx, reduce = "*", output_idx = String[])
        @test N(OpExpr("sin", E[prod]), vu).args[1] === prod
        # A `rad` element is left alone.
        ridx = OpExpr("index", E[VarExpr("r"), VarExpr("i")])
        @test N(OpExpr("cos", E[ridx]), vu).args[1] === ridx
    end

    # The shared fixtures for the three rules, through the public front door
    # (`load_path`, so every {ref} mount resolves, then `validate`).
    @testset "Mount / faq / constant-exponent unit fixtures" begin
        tests_root = joinpath(@__DIR__, "..", "..", "..", "tests")
        for f in (
                "units_mount_leaf.esm", "units_mount_subsystem_consistent.esm",
                "units_mount_toplevel_consistent.esm", "units_faq_filter_consistent.esm",
                "units_constant_exponent_folding.esm",
                "units_symbolic_exponent_undeterminable.esm",
                "units_array_mount_leaf.esm", "units_array_operators_consistent.esm",
                "units_array_mount_index_faq_consistent.esm",
            )
            @testset "valid: $f" begin
                r = EarthSciAST.validate(EarthSciAST.load_path(joinpath(tests_root, "valid", f)))
                @test r.is_valid
                @test isempty(r.structural_errors)
            end
        end
        for (f, pins) in (
                "units_mount_subsystem_wrong_dimension.esm" => ["/models/Probe/variables/probe"],
                "units_mount_subsystem_scale_mismatch.esm" => ["/models/Probe/variables/probe"],
                "units_mount_toplevel_wrong_dimension.esm" => ["/models/Probe/variables/probe"],
                "units_mount_toplevel_scale_mismatch.esm" => ["/models/Probe/variables/probe"],
                "units_faq_filter_mismatch.esm" => ["/models/Probe/variables/n_short"],
                "units_faq_body_mismatch.esm" => ["/models/Probe/variables/total"],
                "units_constant_exponent_mismatch.esm" => [
                    "/models/Powers/variables/T_32",
                    "/models/Powers/variables/L_const",
                ],
                "units_array_index_filter_mismatch.esm" => ["/models/Probe/variables/p_count"],
                "units_array_mount_index_faq_mismatch.esm" => ["/models/Mount/variables/total"],
                "units_array_concat_mismatch.esm" => ["/models/Probe/variables/joined"],
                "units_array_makearray_mismatch.esm" => ["/models/Probe/variables/mixed"],
                "units_array_reshape_mismatch.esm" => ["/models/Probe/variables/out"],
                "units_array_transpose_mismatch.esm" => ["/models/Probe/variables/out"],
                "units_array_broadcast_mismatch.esm" => ["/models/Probe/variables/out"],
                "units_transcendental_argument_degC_under_product.esm" => [
                    "/models/BadUnitsModel/variables/deposition_factor",
                ],
                "units_transcendental_argument_under_product.esm" => [
                    "/models/BadUnitsModel/variables/$v" for v in (
                            "exp_scaled_by_literal", "log_in_multi_factor_product",
                            "sin_scaled_by_literal", "tanh_in_nested_product",
                            "exp_in_product_in_sum", "log10_in_quotient",
                            "exp_in_product_under_power", "atan_in_product_in_exponent",
                            "exp_in_product_under_sign",
                        )
                ],
            )
            @testset "invalid: $f" begin
                r = EarthSciAST.validate(EarthSciAST.load_path(joinpath(tests_root, "invalid", f)))
                @test !r.is_valid
                @test [(e.error_type, e.path) for e in r.structural_errors] ==
                    [("unit_inconsistency", p) for p in pins]
            end
        end
    end

    @testset "a mismatch inside a derivative equation's right-hand side" begin
        # `D(y) = x[m] + z[kg]`: the sides cannot be compared (the right side has
        # no dimension), but the sum inside it is provably inconsistent.
        E = EarthSciAST.ASTExpr
        eq = Equation(
            OpExpr("D", E[VarExpr("y")]; wrt = "t"),
            OpExpr("+", E[VarExpr("x"), VarExpr("z")])
        )
        found = EarthSciAST.equation_unit_findings(eq, Dict("y" => "kg/s", "x" => "m", "z" => "kg", "t" => "s"))
        @test !isempty(found)
    end


    @testset "every unit check site is judged as an error" begin
        E = EarthSciAST.ASTExpr
        MV, U, P = EarthSciAST.ModelVariable, EarthSciAST.UnknownVariable, EarthSciAST.ParameterVariable
        md = EarthSciAST.Metadata("unit-sites")
        unit_errors(file) = sort!(
            [
                (e.error_type, e.path) for e in EarthSciAST.validate_structural(file)
                    if startswith(e.error_type, "unit_")
            ]
        )
        sum_mk = OpExpr("+", E[VarExpr("x"), VarExpr("y")])   # m + kg
        badconst = OpExpr("const", E[]; value = 2.0, units = "not_a_unit")

        # Initialization equations: the two sides, and a mismatch inside one.
        m = EarthSciAST.Model(
            Dict(
                "x" => MV(U; units = "m", default = 1.0),
                "y" => MV(P; units = "kg", default = 1.0),
                "z" => MV(P; units = "m", default = 1.0),
                "w" => MV(
                    P; units = "m", default = 1.0,
                    update = [EarthSciAST.ParameterUpdate("condition"; when = OpExpr(">", E[VarExpr("x"), NumExpr(0.0)]), expression = OpExpr("*", E[VarExpr("z"), badconst]))]
                ),
            ),
            [EarthSciAST.Equation(OpExpr("D", E[VarExpr("x")]; wrt = "t"), OpExpr("*", E[NumExpr(0.1), VarExpr("z")]))];
            initialization_equations = [
                EarthSciAST.Equation(VarExpr("x"), VarExpr("y")),
                EarthSciAST.Equation(VarExpr("z"), sum_mk),
            ]
        )
        f = EarthSciAST.EsmFile("2.3.0", md; models = Dict("M" => m))
        @test unit_errors(f) == [
            ("unit_inconsistency", "/models/M/initialization_equations/0"),
            ("unit_inconsistency", "/models/M/initialization_equations/1"),
            ("unit_parse_error", "/models/M/variables/w/update/expression"),
        ]

        # A reaction system: constraint equations and the inside of a rate.
        rs = ReactionSystem(
            [Species("A"; units = "mol/m^3")],
            [Reaction(Dict("A" => 1), Dict{String, Int}(), OpExpr("+", E[VarExpr("k"), VarExpr("A")]))];
            parameters = [Parameter("k", 1.0; units = "1/s")],
            constraint_equations = [EarthSciAST.Equation(VarExpr("A"), VarExpr("k"))]
        )
        f = EarthSciAST.EsmFile("2.3.0", md; reaction_systems = Dict("R" => rs))
        @test unit_errors(f) == [
            ("unit_inconsistency", "/reaction_systems/R/constraint_equations/0"),
            ("unit_inconsistency", "/reaction_systems/R/reactions/0"),
        ]

        # The same unit spelled two ways is not a default_units mismatch, but a
        # Kelvin unit against an affine Celsius default is.
        same(u, du) = EarthSciAST.EsmFile(
            "2.3.0", md; models = Dict(
                "M" => EarthSciAST.Model(
                    Dict("e" => MV(P; units = u, default_units = du, default = 1.0)), EarthSciAST.Equation[]
                )
            )
        )
        @test isempty(unit_errors(same("J", "N*m")))
        @test unit_errors(same("K", "degC")) == [("unit_inconsistency", "/models/M/variables/e")]
    end

    @testset "the independent variable is the document's" begin
        E = EarthSciAST.ASTExpr
        MV, U = EarthSciAST.ModelVariable, EarthSciAST.UnknownVariable
        # `x [m] = tau` with `tau` the independent variable (seconds) is a
        # mismatch; with `t` the independent variable, `tau` is undeclared.
        m = EarthSciAST.Model(
            Dict("x" => MV(U; units = "m", default = 1.0)),
            [EarthSciAST.Equation(VarExpr("x"), VarExpr("tau"))]
        )
        md = EarthSciAST.Metadata("indep")
        found(dom) = [
            e.path for e in EarthSciAST.validate_structural(
                    EarthSciAST.EsmFile("2.3.0", md; models = Dict("M" => m), domain = dom)
                ) if e.error_type == "unit_inconsistency"
        ]
        @test found(EarthSciAST.Domain(; independent_variable = "tau")) == ["/models/M/variables/x"]
        @test isempty(found(nothing))
    end

end
