import Esm.Units.Registry

/-!
# The unit-string grammar (esm-spec §4.8.2)

This module defines which strings are units, and which unit each one is. A
string is a unit iff `resolve` accepts it. Resolving takes four steps, each a
function here:

1. `normalize`: the Unicode rewrite, always applied before parsing.
2. `lex`: tokens.
3. `parse`: the grammar, to a syntax tree `UExpr`.
   ```
   unit     := term (('*' | '/')? term)*
   term     := atom (('^' | '**') exponent)?
   exponent := '-'? (integer | decimal) | '(' '-'? integer '/' '-'? integer ')'
   atom     := '1' | symbol | '(' unit ')'
   integer  := digit+
   decimal  := digit+ '.' digit+
   ```
4. `UExpr.eval`: each symbol looked up in the registry, and the units combined.
-/

namespace Esm.Units

/-! ## Errors -/

/-- Why a unit string does not resolve. Every one of these is the diagnostic
`unit_parse_error` (esm-spec §4.8.4), with the text of `Err.message`. -/
inductive Err
  | unknownSymbol (s : String)
  | scalingFactor (lit : String)
  | badChar (c : Char)
  | syntax (msg : String)
  | fuel
  deriving DecidableEq, Repr

/-- What the scaling-factor message calls the number. -/
def scalingFactorText : String := "scaling factor"
/-- How the scaling-factor message spells a rational exponent. -/
def rationalExponentText : String := "^(p/q)"

/-- The text of each refusal. A binding may word it differently, except that the
message for a number other than `1` says that the number is a scaling factor and
that a rational exponent is spelled `^(p/q)` (`scaling_factor_message`). -/
def Err.message : Err → String
  | .unknownSymbol s => s!"unknown unit symbol '{s}': not a key of the §4.8.1 registry"
  | .scalingFactor n =>
    "the number " ++ n ++ " is a " ++ scalingFactorText ++
    ", not a unit: the only numeric atom a unit string admits is 1, and a rational exponent " ++
    "is spelled " ++ rationalExponentText
  | .badChar c => s!"unexpected character '{c}' in a unit string"
  | .syntax m => m
  | .fuel => "internal: parser fuel exhausted"

/-! ## Unicode normalisation -/

/-- The ASCII digit of a superscript digit. -/
def supDigit (c : Char) : Option Char :=
  if c = '\u2070' then some '0' else if c = '\u00B9' then some '1'
  else if c = '\u00B2' then some '2' else if c = '\u00B3' then some '3'
  else if c = '\u2074' then some '4' else if c = '\u2075' then some '5'
  else if c = '\u2076' then some '6' else if c = '\u2077' then some '7'
  else if c = '\u2078' then some '8' else if c = '\u2079' then some '9' else none

def isSup (c : Char) : Bool := (supDigit c).isSome

/-- The leading run of superscript digits, transliterated, and the rest. -/
def supRun (cs : List Char) : List Char × List Char :=
  let (run, rest) := cs.span isSup
  (run.filterMap supDigit, rest)

/-- The rewrite of `normalize`, with a step bound. -/
def normalizeAux : Nat → List Char → List Char
  | 0, cs => cs
  | _ + 1, [] => []
  | n + 1, c :: cs =>
    if c = '\u00B0' ∧ cs.head? = some 'C' then 'd' :: 'e' :: 'g' :: 'C' :: normalizeAux n cs.tail
    else if c = '\u00B0' ∧ cs.head? = some 'F' then 'd' :: 'e' :: 'g' :: 'F' :: normalizeAux n cs.tail
    else if c = '\u00B7' ∨ c = '\u22C5' then '*' :: normalizeAux n cs
    else if c = '\u00B5' ∨ c = '\u03BC' then 'u' :: normalizeAux n cs
    else if c = '\u2126' ∨ c = '\u03A9' then 'O' :: 'h' :: 'm' :: normalizeAux n cs
    else if c = '\u207B' ∧ (cs.head?.map isSup) = some true then
      let (ds, rest) := supRun cs
      '^' :: '-' :: ds ++ normalizeAux n rest
    else if isSup c then
      let (ds, rest) := supRun (c :: cs)
      '^' :: ds ++ normalizeAux n rest
    else c :: normalizeAux n cs

/-- Rewrite the Unicode spellings found in the literature to ASCII, in one pass
from left to right, before parsing:

* `°C` becomes `degC` and `°F` becomes `degF`;
* the middot `·` (U+00B7) and the dot operator `⋅` (U+22C5) become `*`;
* the micro sign `µ` (U+00B5) and the Greek mu `μ` (U+03BC) become `u`;
* the ohm sign (U+2126) and the Greek omega `Ω` (U+03A9) become `Ohm`;
* a run of superscript digits, with or without a superscript minus before it,
  becomes `^` and the same digits (`m²` is `m^2`, `s⁻¹` is `s^-1`).

Nothing else is rewritten. A bare `°`, and `°K`, stay as they are and make the
string unresolvable; the angle is spelled `deg`. -/
def normalize (cs : List Char) : List Char := normalizeAux cs.length cs

/-! ## Tokens -/

/-- A token of a unit string. `**` is one token, never two `*`. -/
inductive Tok
  | sym (s : String)
  /-- A numeric literal: its spelling, its exact value, whether it is an integer. -/
  | num (lit : String) (v : ℚ) (isInt : Bool)
  | star | dstar | slash | caret | lp | rp | minus
  deriving DecidableEq, Repr

def isDigitC (c : Char) : Bool := '0' ≤ c && c ≤ '9'
def isAlphaC (c : Char) : Bool := ('a' ≤ c && c ≤ 'z') || ('A' ≤ c && c ≤ 'Z')
/-- Characters that may occur in a symbol run. -/
def isIdent (c : Char) : Bool := isAlphaC c || isDigitC c || c = '_'
def isSpace (c : Char) : Bool := c = ' ' || c = '\t' || c = '\n' || c = '\r'

def digitsVal (ds : List Char) : ℕ := ds.foldl (fun a d => 10 * a + (d.toNat - '0'.toNat)) 0

/-- The tokens of a string, with a step bound: see `lex`. -/
def lexAux : Nat → List Char → Except Err (List Tok)
  | 0, _ => .error .fuel
  | _ + 1, [] => .ok []
  | n + 1, c :: cs =>
    if isSpace c then lexAux n cs
    else if c = '*' then
      match cs with
      | '*' :: cs' => (Tok.dstar :: ·) <$> lexAux n cs'
      | _ => (Tok.star :: ·) <$> lexAux n cs
    else if c = '/' then (Tok.slash :: ·) <$> lexAux n cs
    else if c = '^' then (Tok.caret :: ·) <$> lexAux n cs
    else if c = '(' then (Tok.lp :: ·) <$> lexAux n cs
    else if c = ')' then (Tok.rp :: ·) <$> lexAux n cs
    else if c = '-' then (Tok.minus :: ·) <$> lexAux n cs
    else if c = '%' then (Tok.sym "%" :: ·) <$> lexAux n cs
    else if isIdent c then
      let (run, rest) := (c :: cs).span isIdent
      if run.all isDigitC then
        match rest with
        | '.' :: d :: rest' =>
          if isDigitC d then
            let (fr, rest'') := (d :: rest').span isIdent
            let lit := String.ofList (run ++ '.' :: fr)
            if fr.all isDigitC then
              (Tok.num lit ((digitsVal run : ℚ) + (digitsVal fr : ℚ) / 10 ^ fr.length) false :: ·)
                <$> lexAux n rest''
            else (Tok.sym lit :: ·) <$> lexAux n rest''
          else (Tok.num (String.ofList run) (digitsVal run) true :: ·) <$> lexAux n rest
        | _ => (Tok.num (String.ofList run) (digitsVal run) true :: ·) <$> lexAux n rest
      else (Tok.sym (String.ofList run) :: ·) <$> lexAux n rest
    else .error (.badChar c)

/-- Split a normalized string into tokens: the operators `*`, `**`, `/`, `^`, `-`,
the parentheses, the one-character symbol `%` (whatever stands next to it, so `%h`
is `%` times `h`), and runs of the characters `A-Z a-z 0-9 _`. A run is as long as
it can be and is never split. A run of digits alone, optionally followed by `.`
and more digits alone, is a number. Every other run is one symbol, so `cm3`, `s1`
and `1e3` are symbols, and none of them is a unit. Space, tab, carriage return and
line feed separate tokens and are otherwise dropped. Any other character, such as
`+` or `,`, is refused. -/
def lex (cs : List Char) : Except Err (List Tok) := lexAux (cs.length + 1) cs

/-! ## Syntax trees and the parser -/

/-- The syntax tree of a unit string. `one` is the atom `1`. -/
inductive UExpr
  | one
  | sym (s : String)
  | mul (a b : UExpr)
  | div (a b : UExpr)
  | pow (a : UExpr) (q : ℚ)
  deriving DecidableEq, Repr

/-- `'-'? integer`. -/
def pInt : List Tok → Option (ℚ × List Tok)
  | .minus :: .num _ v true :: ts => some (-v, ts)
  | .num _ v true :: ts => some (v, ts)
  | _ => none

/-- `exponent := integer | decimal | '(' integer '/' integer ')'` (signs allowed). -/
def pExp : List Tok → Except Err (ℚ × List Tok)
  | .minus :: .num _ v _ :: ts => .ok (-v, ts)
  | .num _ v _ :: ts => .ok (v, ts)
  | .lp :: ts =>
    match pInt ts with
    | some (p, .slash :: ts') =>
      match pInt ts' with
      | some (q, .rp :: ts'') =>
        if q = 0 then .error (.syntax "zero denominator in a rational exponent")
        else .ok (p / q, ts'')
      | _ => .error (.syntax "a rational exponent is spelled ^(p/q) with integers p and q")
    | _ => .error (.syntax "a rational exponent is spelled ^(p/q) with integers p and q")
  | _ => .error (.syntax "expected an exponent after '^'")

/-- Does the token list begin a term (an atom)? -/
def startsTerm : List Tok → Bool
  | .num .. :: _ | .sym _ :: _ | .lp :: _ => true
  | _ => false

mutual
def pAtom : Nat → List Tok → Except Err (UExpr × List Tok)
  | 0, _ => .error .fuel
  | _ + 1, .num lit _ _ :: ts => if lit = "1" then .ok (.one, ts) else .error (.scalingFactor lit)
  | _ + 1, .sym s :: ts => .ok (.sym s, ts)
  | n + 1, .lp :: ts =>
    match pUnit n ts with
    | .ok (e, .rp :: ts') => .ok (e, ts')
    | .ok _ => .error (.syntax "missing ')'")
    | .error err => .error err
  | _ + 1, _ => .error (.syntax "expected a unit symbol, 1, or '('")

def pTerm : Nat → List Tok → Except Err (UExpr × List Tok)
  | 0, _ => .error .fuel
  | n + 1, ts =>
    match pAtom n ts with
    | .ok (a, .caret :: ts') | .ok (a, .dstar :: ts') =>
      match pExp ts' with
      | .ok (q, ts'') => .ok (.pow a q, ts'')
      | .error err => .error err
    | r => r

/-- The left fold `acc (op term)*`. -/
def pTail : Nat → UExpr → List Tok → Except Err (UExpr × List Tok)
  | 0, _, _ => .error .fuel
  | n + 1, acc, .star :: ts =>
    match pTerm n ts with
    | .ok (b, ts') => pTail n (.mul acc b) ts'
    | .error err => .error err
  | n + 1, acc, .slash :: ts =>
    match pTerm n ts with
    | .ok (b, ts') => pTail n (.div acc b) ts'
    | .error err => .error err
  | _ + 1, _, .minus :: _ =>
    .error (.syntax "'-' is not an operator in a unit string (a negative exponent is ^-n)")
  | n + 1, acc, ts =>
    if startsTerm ts then
      match pTerm n ts with
      | .ok (b, ts') => pTail n (.mul acc b) ts'
      | .error err => .error err
    else .ok (acc, ts)

def pUnit : Nat → List Tok → Except Err (UExpr × List Tok)
  | 0, _ => .error .fuel
  | n + 1, ts =>
    match pTerm n ts with
    | .ok (a, ts') => pTail n a ts'
    | .error err => .error err
end

/-- Parse a whole token list by the grammar at the top of this module.

* `*`, `/` and juxtaposition (two terms with nothing between them) are one
  precedence level, read from left to right: `J/mol*K` is `(J/mol)*K`. A compound
  denominator needs parentheses, `J/(mol*K)`.
* Two terms with only space between them are multiplied, so a species name is
  not a comment: `kg C/m^2` is kilogram times coulomb per square metre.
* An exponent is a rational number, written `2`, `-1`, `0.5` or `(1/2)`. It has no
  `+` sign and no exponent notation, and it is never a symbol.
* The only number that can stand as a unit is spelled exactly `1`, as in `1/s`.
  Any other number, `1.0` and `01` included, is a scaling factor and is refused
  (`Err.scalingFactor`). So `(m/s)^-1/3` is an error, and the author writes
  `(m/s)^(-1/3)`.
* An empty token list is not a unit, so a string of spaces does not resolve. -/
def parse (ts : List Tok) : Except Err UExpr :=
  match pUnit (4 * ts.length + 8) ts with
  | .ok (e, []) => .ok e
  | .ok (_, .minus :: _) =>
    .error (.syntax "'-' is not an operator in a unit string (a negative exponent is ^-n)")
  | .ok (_, _) => .error (.syntax "unexpected token in a unit string")
  | .error err => .error err

/-! ## Evaluation and resolution -/

/-- The unit a syntax tree denotes: each symbol is looked up in the registry, and
products, quotients and powers act on dimension and scale together. -/
def UExpr.eval : UExpr → Except Err U
  | .one => .ok U.one
  | .sym s =>
    match lookup s with
    | some u => .ok u
    | none => .error (.unknownSymbol s)
  | .mul a b => do return U.mul (← a.eval) (← b.eval)
  | .div a b => do return U.div (← a.eval) (← b.eval)
  | .pow a q => do return U.rpow (← a.eval) q

/-- Resolve a unit string given as characters. The empty string is the
dimensionless key `""`. -/
def resolveChars (cs : List Char) : Except Err U :=
  if cs = [] then .ok (sym "")
  else do
    let ts ← lex (normalize cs)
    let e ← parse ts
    e.eval

/-- The unit a unit string denotes, or why it does not resolve (`unit_parse_error`).
The string resolves iff it is empty (the dimensionless unit) or it passes
`normalize`, `lex`, `parse` and `UExpr.eval`. No binding resolves any other
string. -/
def resolve (s : String) : Except Err U := resolveChars s.toList

/-- Does the string resolve? -/
def Resolves (s : String) : Prop := ∃ u, resolve s = .ok u

end Esm.Units
