import Lean
import Init.Data.Rat

open Lean

namespace EpistemicCore

inductive Truth where
  | yes | no | unknown
  deriving DecidableEq, Repr

def triOr : Truth → Truth → Truth
  | .yes, _ => .yes | _, .yes => .yes
  | .no, .no => .no | _, _ => .unknown

def truthJson : Truth → Json
  | .yes => .bool true | .no => .bool false | .unknown => .null

inductive Value where
  | number (value : JsonNumber)
  | rational (value : Rat)
  | text (value : String)
  | boolean (value : Bool)

def Value.toJson : Value → Json
  | .number n => .num n | .text s => .str s | .boolean b => .bool b
  | .rational r => if r.den == 1 then .num (JsonNumber.fromInt r.num)
      else Json.mkObj [("rational", Json.arr #[.str (toString r.num), .str (toString r.den)])]

def rationalOfJson (j : Json) : Option Rat := do
  let fields ← j.getObj?.toOption
  if fields.size != 1 then none else do
    let pair ← (← j.getObjVal? "rational" |>.toOption).getArr?.toOption
    if pair.size != 2 then none else do
      let ns ← pair[0]!.getStr?.toOption
      let ds ← pair[1]!.getStr?.toOption
      if ns.length > 1024 || ds.length > 1024 then none else do
      let n ← ns.toInt?
      let d ← ds.toNat?
      if d == 0 then none
      else some (mkRat n d)

def valueOf : Json → Option Value
  | .num n => some (.number n)
  | .str s => some (.text s)
  | .bool b => some (.boolean b)
  | j@(.obj _) => (rationalOfJson j).map Value.rational
  | _ => none

def valueJson : Option Value → Json
  | some value => value.toJson | none => .null

def numericValue : Value → Option Rat
  | .rational r => some r
  | .number n => if n.exponent > 256 || (toString n.mantissa).length > 1024 then none
      else some (mkRat n.mantissa (10 ^ n.exponent))
  | _ => none

def equalValue (a b : Value) : Option Bool :=
  match numericValue a, numericValue b with
  | some x, some y => some (x == y)
  | _, _ => match a, b with
  | .number a, .number b => some (compare a b == .eq)
  | .text a, .text b => some (a == b)
  | .boolean a, .boolean b => some (a == b)
  | _, _ => none

-- These wrappers intentionally have no coercion between them.
structure Current where
  value : Option Value
  role : String

structure AtReview where
  value : Option Value

def changed (current : Current) (reviewed : AtReview) : Truth :=
  match current.value, reviewed.value with
  | some a, some b => match equalValue a b with
      | some true => .no | some false => .yes | none => .unknown
  | _, _ => .unknown

inductive Op where
  | eq | ne | lt | le | gt | ge
  deriving DecidableEq

def applyOp (op : Op) (order : Ordering) : Bool :=
  match op with
  | .eq => order == .eq | .ne => order != .eq
  | .lt => order == .lt | .le => order != .gt
  | .gt => order == .gt | .ge => order != .lt

def compareCurrent (op : Op) (a b : Current) : Truth :=
  let result : Option Bool := match a.value, b.value with
    | some (.number x), some (.number y) => some (applyOp op (compare x y))
    | some x, some y =>
        match numericValue x, numericValue y with
        | some u, some v => some (applyOp op (if u < v then .lt else if v < u then .gt else .eq))
        | _, _ => if op == .eq then equalValue x y
                  else if op == .ne then (equalValue x y).map (! ·)
                  else none
    | _, _ => none
  match result with
  | some true => .yes | some false => .no | none => .unknown

structure Assessment where
  movement : Truth
  falsifier : Truth

def Assessment.acceptsFalsified (state : Assessment) (expected : Bool) : Bool :=
  match state.falsifier with
  | .unknown => false | .yes => expected | .no => !expected

def Assessment.reviewTrigger (state : Assessment) : Truth := triOr state.movement state.falsifier

theorem missing_current_is_unknown (op : Op) (b : Current) :
    compareCurrent op { value := none, role := "unavailable" } b = .unknown := by
  cases b with
  | mk value role => cases value <;> rfl

theorem changed_does_not_falsify (movement : Truth) :
    Assessment.acceptsFalsified ⟨movement, .no⟩ true = false := rfl

theorem unknown_is_not_a_negative_result (movement : Truth) :
    Assessment.acceptsFalsified ⟨movement, .unknown⟩ false = false := rfl

theorem unchanged_and_untriggered : triOr .no .no = .no := rfl

def field (object : Json) (key : String) : Json :=
  (object.getObjVal? key).toOption.getD .null

def stringField (object : Json) (key : String) : String :=
  ((field object key).getStr?).toOption.getD ""

def nodeOf (record : Json) (id : String) : Json := field (field record "nodes") id
def bodyOf (record : Json) (id : String) : Json :=
  let node := nodeOf record id
  if field node "assessment_body" != .null then field node "assessment_body" else field node "body"

def hasPriorRole (node : Json) : Bool :=
  (((field node "states").getArr?).toOption.getD #[]).any (· == Json.str "prior")

def hasState (node : Json) (state : String) : Bool :=
  (((field node "states").getArr?).toOption.getD #[]).any (· == Json.str state)

/-- A request-local lookup table for dotted identifiers.  The anchor is
the first (up to three) characters of the segment after an identifier's first
dot. Every possible substring match must put that anchor after a dot in the
text. The full literal identifier is always checked before declaring a match. -/
structure IndexedRecord where
  raw : Json
  byAnchor : Std.HashMap String (Array String)
  crowded : Array String

instance : Coe IndexedRecord Json := ⟨IndexedRecord.raw⟩

def indexRecord (raw : Json) : IndexedRecord := Id.run do
  let mut byAnchor : Std.HashMap String (Array String) := {}
  if let .obj nodes := field raw "nodes" then
    for (id, _) in nodes.toList do
      if let _ :: segment :: _ := id.splitOn "." then
        let anchor := (segment.take 3).toString
        byAnchor := byAnchor.insert anchor ((byAnchor.getD anchor #[]).push id)
  -- For a crowded bucket, comparing every candidate can be quadratic in
  -- record size. Put its keys into one sorted prefix-free search table.
  let mut denseKeys : Std.HashSet String := {}
  for (anchor, ids) in byAnchor do
    if ids.size > 32 then denseKeys := denseKeys.insert anchor
  let mut crowded : Array String := #[]
  if !denseKeys.isEmpty then
    if let .obj nodes := field raw "nodes" then
      for (id, _) in nodes do
        if let _ :: segment :: _ := id.splitOn "." then
          if denseKeys.contains (segment.take 3).toString then
            -- Nodes are ordered by id. A previous prefix already witnesses
            -- every substring in which its longer descendant could match.
            if !crowded.back?.any (fun prev => id.startsWith prev) then
              crowded := crowded.push id
    for anchor in denseKeys do byAnchor := byAnchor.insert anchor #[]
  return ⟨raw, byAnchor, crowded⟩

/-- Prefix-free sorted keys are disjoint intervals in lexical order. At each
character boundary a binary search finds a matching prefix, if one exists;
slices share the text storage. -/
private def containsCrowded (keys : Array String) (text : String) : Bool := Id.run do
  let mut tail := text.toSlice
  while !tail.isEmpty do
    let mut lo := 0
    let mut hi := keys.size
    while lo < hi do
      let mid := (lo + hi) / 2
      let key := keys[mid]!
      if tail.startsWith key then return true
      if compare key.toSlice tail == .lt then lo := mid + 1 else hi := mid
    tail := tail.drop 1
  return false

def refersToRecord (record : IndexedRecord) (text : String) : Bool := Id.run do
  if !text.contains '.' then return false
  let mut triedDense := false
  let mut tried : Std.HashSet String := {}
  for segment in (text.splitOn ".").drop 1 do
    let anchor := (segment.take 3).toString
    for n in [:anchor.length + 1] do
      let key := (anchor.take n).toString
      if !tried.contains key then
        tried := tried.insert key
        if let some candidates := record.byAnchor[key]? then
          if candidates.isEmpty then
            if !triedDense then
              triedDense := true
              if containsCrowded record.crowded text then return true
          else if candidates.any (fun id => text.contains id) then return true
  return false

def ambiguousValue (record : IndexedRecord) : Json → Bool
  | .str text => refersToRecord record text
  | _ => false

def recordedCurrent (record : IndexedRecord) (id : String) : Current := Id.run do
  let node := nodeOf record id
  let body := bodyOf record id
  if field body "rule" != .null then
    return { value := none, role := "unevaluated_rule" }
  -- The native reader also stores expressions in v/quoted. Referential text needs an
  -- explicit literal/derived distinction; conservatively refuse to compare it here.
  if let some value := valueOf (field body "v") then
    if ambiguousValue record (field body "v") then
      return { value := none, role := "unevaluated_referential_text" }
    return { value, role := if hasPriorRole node then "prior_premise" else "recorded_value" }
  if let some value := valueOf (field body "quoted") then
    if ambiguousValue record (field body "quoted") then
      return { value := none, role := "unevaluated_referential_text" }
    return { value, role := "recorded_quote" }
  if let some value := valueOf (field body "verdict") then
    return { value, role := "recorded_judgment_claim" }
  if let some stamp := ((field body "read").getStr?).toOption then
    return { value := some (.text ("read " ++ stamp)), role := "source_read_stamp" }
  return { value := none, role := "unavailable" }

inductive Arithmetic where
  | add | sub | mul | div

inductive Expr where
  | literal (value : Value)
  | reference (id : String)
  | binary (op : Arithmetic) (left right : Expr)

def exactKeys (j : Json) (keys : List String) : Bool :=
  match j with
  | .obj fields => fields.size == keys.length && fields.all (fun key _ => keys.contains key)
  | _ => false

def arithmeticOp : String → Option Arithmetic
  | "add" => some .add | "sub" => some .sub | "mul" => some .mul | "div" => some .div | _ => none

def boundedNumberToken (text : String) : Bool :=
  if text.isEmpty || text.length > 512 ||
      !text.toList.all (fun c => c.isDigit || ['-', '+', '.', 'e', 'E'].contains c) then false
  else
    let parts := (text.replace "E" "e").splitOn "e"
    if parts.length > 2 then false
    else if parts.length == 2 then
      match (parts[1]!.replace "+" "").toInt? with | some e => e.natAbs ≤ 256 | none => false
    else true

def parseExpr : Nat → Json → Except String Expr
  | 0, _ => .error "expression_depth_limit"
  | fuel + 1, j => do
    if exactKeys j ["ref"] then
      let id ← (field j "ref").getStr?
      if id.isEmpty || id.length > 500 then throw "invalid_reference"
      return .reference id
    if exactKeys j ["num"] then
      let text ← (field j "num").getStr?
      if !boundedNumberToken text then throw "invalid_number"
      let .num n ← Json.parse text | throw "invalid_number"
      let some exact := numericValue (.number n) | throw "number_limit"
      return .literal (.rational exact)
    if exactKeys j ["text"] then return .literal (.text (← (field j "text").getStr?))
    if exactKeys j ["bool"] then return .literal (.boolean (← (field j "bool").getBool?))
    if !exactKeys j ["op", "args"] then throw "invalid_expression_fields"
    let some operation := arithmeticOp (stringField j "op") | throw "unsupported_operator"
    let args ← (field j "args").getArr?
    if args.size != 2 then throw "binary_operator_requires_two_arguments"
    return .binary operation (← parseExpr fuel args[0]!) (← parseExpr fuel args[1]!)

def exprRefs : Expr → List String
  | .reference id => [id] | .literal _ => []
  | .binary _ a b => (exprRefs a ++ exprRefs b).eraseDups

def boundedRat (r : Rat) : Except String Value :=
  if (toString r.num).length > 1024 || (toString r.den).length > 1024 then .error "number_limit"
  else .ok (.rational r)

abbrev EvalM := ExceptT String (StateM (Std.HashMap String Value))

mutual
def evalExpr : Nat → IndexedRecord → List String → Expr → EvalM Value
  | 0, _, _, _ => throw "evaluation_depth_limit"
  | fuel + 1, record, visiting, expression => do
    match expression with
    | .literal value => return value
    | .reference id => evalNode fuel record visiting id
    | .binary operation left right =>
      let a ← evalExpr fuel record visiting left
      let b ← evalExpr fuel record visiting right
      let some x := numericValue a | throw "numeric_operands_required"
      let some y := numericValue b | throw "numeric_operands_required"
      let result ← match operation with
        | .add => pure (x + y) | .sub => pure (x - y) | .mul => pure (x * y)
        | .div => if y.num == 0 then throw "division_by_zero" else pure (x / y)
      match boundedRat result with | .ok value => return value | .error why => throw why

def evalNode : Nat → IndexedRecord → List String → String → EvalM Value
  | 0, _, _, _ => throw "evaluation_depth_limit"
  | fuel + 1, record, visiting, id => do
    if visiting.contains id then throw "cyclic_reference"
    if let some value := (← get)[id]? then return value
    if nodeOf record id == .null then throw "missing_reference"
    let rule := field (bodyOf record id) "rule"
    let value ← if rule != .null then do
      let expression ← match parseExpr 64 rule with
        | .ok e => pure e | .error reason => throw (if rule.getStr?.isOk then "unevaluated_rule" else reason)
      evalExpr fuel record (id :: visiting) expression
    else
      match (recordedCurrent record id).value with
      | some value => pure value | none => throw (recordedCurrent record id).role
    modify (fun cache => cache.insert id value)
    return value
end

def currentOf (record : IndexedRecord) (id : String) : Current :=
  if field (bodyOf record id) "rule" == .null then recordedCurrent record id
  else match ((evalNode 256 record [] id).run).run' {} with
    | .ok value => { value := some value, role := "derived_value" }
    | .error reason => { value := none, role := reason }

def reviewedOf (judgment : Json) (id : String) : AtReview :=
  let snapshot := field (field judgment "seen") id
  { value := valueOf (if field snapshot "computed" != .null then field (field snapshot "computed") "value" else snapshot) }

def parseOp : String → Option Op
  | "==" => some .eq | "!=" => some .ne | "<" => some .lt
  | "<=" => some .le | ">" => some .gt | ">=" => some .ge | _ => none

structure PredicateResult where
  evaluation : Truth
  reason : String
  reads : List String

def predicateSpace (c : Char) : Bool :=
  c == ' ' || c == '\t' || c == '\r' || c == '\n'

def barePredicateReference (text : String) : Bool :=
  !text.isEmpty && text.toList.all (fun c =>
    c.toNat >= 0x20 && !predicateSpace c &&
    !(['\'', '"', '\\', '[', ']', '{', '}', '<', '>', '=', '!'] : List Char).contains c)

def predicateParts (text : String) : Option (String × String × String) := do
  -- Split only the reference and operator. Keep the complete RHS, including
  -- significant spaces inside quotes; ASCII whitespace outside it is ignored.
  let input := text.toList.dropWhile predicateSpace
  let left := input.takeWhile (fun c => !predicateSpace c)
  let afterLeft := (input.dropWhile (fun c => !predicateSpace c)).dropWhile predicateSpace
  let operator := afterLeft.takeWhile (fun c => !predicateSpace c)
  let right := ((afterLeft.dropWhile (fun c => !predicateSpace c)).dropWhile predicateSpace).reverse
  let right := (right.dropWhile predicateSpace).reverse
  if left.isEmpty || operator.isEmpty || right.isEmpty then none
  else some (String.ofList left, String.ofList operator, String.ofList right)

def singleQuotedChars : List Char → List Char → Option String
  | [], _ => none
  | c :: rest, reversed =>
      if c == '\'' then
        if rest.isEmpty then some (String.ofList reversed.reverse) else none
      else if c == '\\' then
        match rest with
        | escaped :: tail =>
            if escaped == '\\' || escaped == '\'' then singleQuotedChars tail (escaped :: reversed)
            else none
        | [] => none
      else if c.toNat < 0x20 then none
      else singleQuotedChars rest (c :: reversed)

inductive PredicateOperand where
  | literal (value : Value)
  | reference (id : String)

def predicateOperand (text : String) : Except String PredicateOperand :=
  -- JSON scalar literals keep JSON's escaping rules. Single quotes are a small
  -- additional syntax: only \\ and \' escapes, no raw U+0000..U+001F or suffix.
  -- The native reader merely strips quote characters; this checked subset does
  -- not inherit its permissive handling of malformed quotes or bare prose.
  match Json.parse text with
  | .ok literal => match valueOf literal with
      | some value => .ok (.literal value)
      | none => .error "unsupported_literal"
  | .error _ =>
      match text.toList with
      | '\'' :: rest => match singleQuotedChars rest [] with
          | some value => .ok (.literal (.text value))
          | none => .error "malformed_literal"
      | _ =>
          if barePredicateReference text then .ok (.reference text)
          else .error "unsupported_or_malformed_rhs"

def evaluateLegacyPredicate (record : IndexedRecord) (dependencies : List String) (text : String) : PredicateResult := Id.run do
  -- One whitespace-separated reference, operator, and literal/reference RHS.
  -- No expression evaluation: richer or malformed syntax remains unknown.
  let some (left, operator, right) := predicateParts text
    | return ⟨.unknown, if text.isEmpty then "not_declared" else "unsupported_syntax", []⟩
  if !barePredicateReference left then
    return ⟨.unknown, "unsupported_syntax", []⟩
  let some op := parseOp operator
    | return ⟨.unknown, "unsupported_operator", []⟩
  if !dependencies.contains left then
    return ⟨.unknown, "undeclared_reference", [left]⟩
  match predicateOperand right with
  | .error reason => return ⟨.unknown, reason, [left]⟩
  | .ok (.literal value) =>
      let answer := compareCurrent op (currentOf record left) { value, role := "literal" }
      return ⟨answer, if answer == .unknown then "missing_or_incompatible_value" else "evaluated_current_values", [left]⟩
  | .ok (.reference id) =>
      if !dependencies.contains id then
        return ⟨.unknown, "undeclared_or_unsupported_rhs", [left, id]⟩
      let answer := compareCurrent op (currentOf record left) (currentOf record id)
      return ⟨answer, if answer == .unknown then "missing_or_incompatible_value" else "evaluated_current_values", [left, id]⟩

def structuredCompareOp : String → Option Op
  | "eq" => some .eq | "ne" => some .ne | "lt" => some .lt
  | "le" => some .le | "gt" => some .gt | "ge" => some .ge | _ => none

def structuredPredicate (record : IndexedRecord) (dependencies : List String) (j : Json) : Except String PredicateResult := do
  if !exactKeys j ["op", "args"] then throw "invalid_predicate_fields"
  let some operation := structuredCompareOp (stringField j "op") | throw "unsupported_comparison"
  let args ← (field j "args").getArr?
  if args.size != 2 then throw "comparison_requires_two_arguments"
  let left ← parseExpr 64 args[0]!
  let right ← parseExpr 64 args[1]!
  let refs := (exprRefs left ++ exprRefs right).eraseDups
  if refs.isEmpty then return ⟨.unknown, "predicate_needs_a_reference", []⟩
  if !(refs.all dependencies.contains) then return ⟨.unknown, "undeclared_reference", refs⟩
  let action : EvalM (Value × Value) := do
    let a ← evalExpr 256 record [] left
    let b ← evalExpr 256 record [] right
    return (a, b)
  match action.run.run' {} with
  | .error reason => return ⟨.unknown, reason, refs⟩
  | .ok (a, b) =>
    let answer := compareCurrent operation ⟨some a, "expression"⟩ ⟨some b, "expression"⟩
    return ⟨answer, if answer == .unknown then "incompatible_values" else "evaluated_structured_expression", refs⟩

def evaluatePredicate (record : IndexedRecord) (dependencies : List String) (expression : Json) : PredicateResult :=
  match expression with
  | .null => evaluateLegacyPredicate record dependencies ""
  | .str text => evaluateLegacyPredicate record dependencies text
  | .obj _ => match structuredPredicate record dependencies expression with
    | .ok result => result | .error why => ⟨.unknown, why, []⟩
  | _ => ⟨.unknown, "unsupported_predicate_type", []⟩

def ruleChanged (record : IndexedRecord) (judgment : Json) (id : String) : Option Bool :=
  let snapshot := field (field (field judgment "seen") id) "computed"
  if snapshot == .null then none else some (field snapshot "rule" != field (bodyOf record id) "rule")

def premiseMovement (record : IndexedRecord) (judgment : Json) (id : String) : Truth :=
  if ruleChanged record judgment id == some true then .yes
  else changed (currentOf record id) (reviewedOf judgment id)

def premiseJson (record : IndexedRecord) (judgment : Json) (id : String) : Json :=
  let current := currentOf record id
  let reviewed := reviewedOf judgment id
  Json.mkObj [
    ("id", toJson id), ("role", toJson current.role),
    ("current_recorded_value", valueJson current.value),
    ("value_at_review", valueJson reviewed.value),
    ("changed", truthJson (premiseMovement record judgment id)),
    ("rule_changed", match ruleChanged record judgment id with | some b => toJson b | none => .null),
    ("confidence_owner", if current.role == "prior_premise" then toJson id else .null),
    ("source_ref", toJson ("node:" ++ id))]

def judgmentConfidence (judgment : Json) : Option Value := valueOf (field judgment "confidence")

def dependenciesOf (body : Json) : Except String (List String) := do
  let values ← (field body "rests_on").getArr?
  values.toList.mapM Json.getStr?

def movementOf (record : IndexedRecord) (body : Json) (dependencies : List String) : Truth :=
  dependencies.foldl
    (fun prior dep => triOr prior (premiseMovement record body dep)) .no

def predicateJson (expression : Json) (result : PredicateResult) : Json :=
  Json.mkObj [("expression", expression), ("holds_on_current_values", truthJson result.evaluation),
    ("reason", toJson result.reason), ("reads", toJson result.reads)]

def bundle (record : IndexedRecord) (id : String) : Except String Json := do
  let node := nodeOf record id
  if stringField node "kind" != "judgment" then throw "not_a_judgment"
  let body := bodyOf record id
  let claim := stringField body "verdict"
  if claim.isEmpty then throw "missing_claim_body; an ID is not a claim"
  let dependencies ← dependenciesOf body
  match field body "wrong_if" with
  | .null | .str _ | .obj _ => pure ()
  | _ => throw "unsupported_predicate_type; wrong_if must be text or a structured comparison"
  let predicate := field body "wrong_if"
  let result := evaluatePredicate record dependencies predicate
  let movement := movementOf record body dependencies
  let assessment : Assessment := ⟨movement, result.evaluation⟩
  return Json.mkObj [
    ("id", toJson id), ("recorded_claim", toJson claim),
    ("recorded_status", field (field node "body") "status"),
    ("declared_conflict", toJson (hasState node "contested")),
    ("conflict_scope", toJson "Declared record flag only; it does not establish or refute the claim."),
    ("premises", toJson (dependencies.map (premiseJson record body))),
    ("premise_changed", truthJson movement),
    ("falsifier", predicateJson predicate result),
    ("mechanical_review_trigger", truthJson assessment.reviewTrigger),
    ("human_reopener", Json.mkObj [("declaration", field body "reopened_by"), ("evaluation", toJson "not_evaluated")]),
    ("declared_gap", Json.mkObj [("declaration", field body "blocked_on"), ("evaluation", toJson "not_evaluated")]),
    ("declared_judgment_confidence", valueJson (judgmentConfidence body)),
    ("confidence_note", toJson "Premise confidence is not inherited by the judgment."),
    ("scope", toJson "Computed from this supplied record. Not a proof of source truth or authorization.")]

def valueMatches (actual : Option Value) (expected : Json) : Bool :=
  match actual, valueOf expected with
  | some a, some b => (equalValue a b).getD false
  | _, _ => false

def checkAssertion (record : IndexedRecord) (assertion : Json) : Json := Id.run do
  let kind := stringField assertion "kind"
  let id := stringField assertion "id"
  let expected := field assertion "expected"
  let allowed := if kind == "at_review" then ["kind", "id", "expected", "dependency"]
                 else ["kind", "id", "expected"]
  let validFields := match assertion with
    | .obj fields => fields.all (fun key _ => allowed.contains key)
    | _ => false
  if !validFields then
    return Json.mkObj [("kind", toJson kind), ("id", toJson id), ("accepted", .bool false),
      ("reason", toJson "unsupported_assertion_fields; extra prose is not certified")]
  let body := bodyOf record id
  let mut actual : Json := .null
  let mut accepted := false
  let mut reason := "unsupported_or_unavailable_claim"
  if kind == "current" then
    let value := (currentOf record id).value
    actual := valueJson value
    accepted := valueMatches value expected
    reason := "checked_against_current_recorded_value"
  else if kind == "at_review" then
    let dependency := stringField assertion "dependency"
    let value := (reviewedOf body dependency).value
    actual := valueJson value
    accepted := valueMatches value expected
    reason := "checked_against_historical_review_snapshot"
  else if kind == "falsifier_holds" then
    if let .ok dependencies := dependenciesOf body then
      let result := evaluatePredicate record dependencies (field body "wrong_if")
      actual := truthJson result.evaluation
      let assessment : Assessment := ⟨movementOf record body dependencies, result.evaluation⟩
      if let .bool value := expected then
        accepted := stringField (nodeOf record id) "kind" == "judgment" && assessment.acceptsFalsified value
      reason := result.reason
  else if kind == "judgment_confidence" then
    let value := judgmentConfidence body
    actual := valueJson value
    accepted := stringField (nodeOf record id) "kind" == "judgment" && valueMatches value expected
    reason := "only_explicit_judgment_confidence; no_premise_inheritance"
  else if kind == "claim_text" then
    let value := valueOf (field body "verdict")
    actual := valueJson value
    accepted := stringField (nodeOf record id) "kind" == "judgment" && valueMatches value expected
    reason := "exact_recorded_claim_only; an_ID_does_not_supply_claim_text"
  return Json.mkObj [("kind", toJson kind), ("id", toJson id), ("accepted", toJson accepted),
    ("expected", expected), ("actual", actual), ("reason", toJson reason)]

structure ScanRow where
  id : String
  result : Except String Json

def ScanRow.succeeded (row : ScanRow) : Bool :=
  match row.result with | .ok _ => true | .error _ => false

def successCount (rows : List ScanRow) : Nat := (rows.filter ScanRow.succeeded).length
def errorCount (rows : List ScanRow) : Nat := (rows.filter (fun row => !row.succeeded)).length

theorem scan_accounts_for_every_row (rows : List ScanRow) :
    successCount rows + errorCount rows = rows.length := by
  induction rows with
  | nil => rfl
  | cons row rest ih =>
      cases h : row.succeeded <;>
        simp [successCount, errorCount, h] at ih ⊢ <;> omega

def declarationView (record : IndexedRecord) (row : ScanRow) : Json :=
  let body := bodyOf record row.id
  let executable := match row.result with
    | .ok value => field value "falsifier"
    | .error message => Json.mkObj [
        ("expression", field body "wrong_if"), ("holds_on_current_values", .null),
        ("reads", toJson ([] : List String)), ("reason", toJson "assessment_error"), ("error", toJson message)]
  Json.mkObj [("executable", executable),
    ("blocked_on", Json.mkObj [("declaration", field body "blocked_on"), ("evaluation", toJson "not_evaluated")]),
    ("reopened_by", Json.mkObj [("declaration", field body "reopened_by"), ("evaluation", toJson "not_evaluated")])]

def eventConditions (conditions : Json) (ids : List String) : Json :=
  Json.mkObj ((ids.filter (fun id => field conditions id != .null)).map fun id => (id, field conditions id))

def changeIdentity (premise : Json) : Json :=
  Json.mkObj ((["id", "role", "current_recorded_value", "value_at_review"] : List String).map
    fun name => (name, field premise name))

def eventsOf (record : IndexedRecord) (conditions : Json) (assessments errors : List Json) : Json := Id.run do
  let mut events : List Json := []
  let nodes := ((field record "nodes").getObj?).toOption.getD {}
  let conflicts := nodes.foldl (init := []) fun acc id node =>
    if hasState node "contested" then id :: acc else acc
  for id in conflicts do
    events := events ++ [Json.mkObj [("kind", toJson "contested"), ("id", toJson id),
      ("affected", toJson [id]), ("details_ref", toJson ("node:" ++ id)),
      ("basis", toJson "declared state; conflict content may need native hypotheses"),
      ("conditions", eventConditions conditions [id])]]
  for error in errors do
    let id := stringField error "id"
    events := events ++ [Json.mkObj [("kind", toJson "unreadable"), ("id", toJson id),
      ("affected", toJson [id]), ("error", field error "error"),
      ("conditions", eventConditions conditions [id])]]
  let changes := assessments.flatMap fun assessment =>
    let premises := (((field assessment "premises").getArr?).toOption.getD #[]).toList.zipIdx
    (premises.filter fun pair => field pair.1 "changed" == .bool true).map fun pair =>
      (changeIdentity pair.1, stringField assessment "id", pair.2)
  let identities := (changes.map (fun row => row.1)).eraseDups
  for identity in identities do
    let matching := changes.filter (fun row => row.1 == identity)
    let affected := (matching.map (fun row => row.2.1)).eraseDups.mergeSort (· ≤ ·)
    let fields := (["id", "role", "current_recorded_value", "value_at_review"] : List String).map
      fun name => (name, field identity name)
    let refs := Json.mkObj (matching.map fun row =>
      (row.2.1, toJson ("checked:" ++ row.2.1 ++ "#/premises/" ++ toString row.2.2)))
    events := events ++ [Json.mkObj (fields ++ [("kind", toJson "premise_change"),
      ("affected", toJson affected), ("premise_refs", refs), ("conditions", eventConditions conditions affected)])]
  for assessment in assessments do
    let id := stringField assessment "id"
    let predicate := field assessment "falsifier"
    let missing := (((field assessment "premises").getArr?).toOption.getD #[]).toList.filter
      (fun p => field p "changed" == .null)
    let triggered := field predicate "holds_on_current_values" == .bool true
    let condition := field conditions id
    let undeclared := stringField predicate "reason" == "not_declared" &&
      field (field condition "blocked_on") "declaration" == .null &&
      field (field condition "reopened_by") "declaration" == .null
    if triggered || !missing.isEmpty || (field predicate "holds_on_current_values" == .null &&
        stringField predicate "reason" != "not_declared") || undeclared then
      events := events ++ [Json.mkObj [("kind", toJson (if triggered then "triggered" else "uncheckable")),
        ("id", toJson id), ("affected", toJson [id]), ("falsifier", predicate),
        ("unknown_comparisons", toJson (missing.map (fun p => stringField p "id"))),
        ("comparison_details", toJson missing),
        ("details_ref", toJson ("checked:" ++ id)), ("conditions", eventConditions conditions [id])]]
  let rank (event : Json) : Nat := match stringField event "kind" with
    | "contested" | "unreadable" => 0 | "triggered" => 1 | "uncheckable" => 2 | _ => 3
  let size (event : Json) := (((field event "affected").getArr?).toOption.getD #[]).size
  let sorted := events.mergeSort fun a b =>
    if rank a != rank b then rank a < rank b
    else if size a != size b then size a > size b
    else a.compress ≤ b.compress
  return Json.mkObj (sorted.zipIdx.map fun (event, index) => ("e" ++ toString (index + 1), event))

def scanRecord (record : IndexedRecord) : Except String Json := do
  let nodes ← (field record "nodes").getObj?
  let ids := nodes.foldl (init := []) fun ids id node =>
    if stringField node "kind" == "judgment" then id :: ids else ids
  let rows := ids.map (fun id => ScanRow.mk id (bundle record id))
  let assessments := rows.filterMap fun row => match row.result with
    | .ok value => some value | .error _ => none
  let errors := rows.filterMap fun row => match row.result with
    | .ok _ => none
    | .error message => some (Json.mkObj [("id", toJson row.id), ("error", toJson message)])
  let count (predicate : Json → Bool) := (assessments.filter predicate).length
  let conditions := Json.mkObj (rows.map fun row => (row.id, declarationView record row))
  return Json.mkObj [
    ("assessments", toJson assessments), ("errors", toJson errors),
    ("conditions", conditions), ("events", eventsOf record conditions assessments errors),
    ("counts", Json.mkObj [
      ("nodes", toJson (nodes.foldl (init := 0) fun n _ _ => n + 1)),
      ("judgments", toJson rows.length), ("assessed", toJson (successCount rows)),
      ("errors", toJson (errorCount rows)),
      ("contested", toJson (nodes.foldl (init := 0) fun n _ node =>
        n + if hasState node "contested" then 1 else 0)),
      ("human_reopener_declared", toJson ((ids.filter fun id => field (bodyOf record id) "reopened_by" != .null).length)),
      ("gap_declared", toJson ((ids.filter fun id => field (bodyOf record id) "blocked_on" != .null).length)),
      ("premise_changed", toJson (count (fun value => field value "premise_changed" == .bool true))),
      ("premise_comparison_incomplete", toJson (count (fun value =>
        (((field value "premises").getArr?).toOption.getD #[]).any
          (fun premise => field premise "changed" == .null)))),
      ("falsifier_triggered", toJson (count (fun value => field (field value "falsifier") "holds_on_current_values" == .bool true))),
      ("falsifier_not_triggered", toJson (count (fun value => field (field value "falsifier") "holds_on_current_values" == .bool false))),
      ("falsifier_not_declared", toJson (count (fun value => stringField (field value "falsifier") "reason" == "not_declared"))),
      ("falsifier_unknown", toJson (count (fun value =>
        field (field value "falsifier") "holds_on_current_values" == .null &&
        stringField (field value "falsifier") "reason" != "not_declared")))])]

structure ViewCell where
  kind : String
  key : String
  topic : String
  members : List String
  conflicts : List String
  questions : List String
  attention : List String
  edgeIndices : List Nat
  linkRef : String
  relationCounts : Json

def coversExactly (expected actual : List String) : Bool := decide (expected.Perm actual)

def keepsConflicts (conflicts : List String) (cells : List ViewCell) : Bool :=
  conflicts.all fun id => cells.any fun cell => cell.members.contains id && cell.conflicts.contains id

def keepsLinks (edgeCount : Nat) (cells : List ViewCell) : Bool :=
  decide ((List.range edgeCount).Perm (cells.flatMap ViewCell.edgeIndices)) &&
  cells.all fun cell => cell.edgeIndices.isEmpty || !cell.linkRef.isEmpty

def acceptsView (ids conflicts : List String) (edgeCount : Nat) (cells : List ViewCell) : Bool :=
  coversExactly ids (cells.flatMap ViewCell.members) &&
  keepsConflicts conflicts cells && keepsLinks edgeCount cells

theorem accepted_view_preserves_conflict_signal
    (ids conflicts : List String) (edgeCount : Nat) (cells : List ViewCell)
    (h : acceptsView ids conflicts edgeCount cells = true) :
    keepsConflicts conflicts cells = true := by
  simp only [acceptsView, Bool.and_eq_true] at h
  exact h.1.2

theorem accepted_view_accounts_for_every_link
    (ids conflicts : List String) (edgeCount : Nat) (cells : List ViewCell)
    (h : acceptsView ids conflicts edgeCount cells = true) :
    (List.range edgeCount).Perm (cells.flatMap ViewCell.edgeIndices) := by
  simp only [acceptsView, Bool.and_eq_true] at h
  have links := h.2
  simp only [keepsLinks, Bool.and_eq_true, decide_eq_true_eq] at links
  exact links.1

def stringList (value : Json) : Except String (List String) := do
  (← value.getArr?).toList.mapM Json.getStr?

def parseCell (value : Json) : Except String ViewCell := do
  return { kind := ← (field value "kind").getStr?, key := ← (field value "key").getStr?,
           topic := ← (field value "topic").getStr?,
           members := ← stringList (field value "members"),
           conflicts := ← stringList (field value "conflicts"),
           questions := ← stringList (field value "questions"),
           attention := ← stringList (field value "attention"),
           edgeIndices := ← (← (field value "edge_indices").getArr?).toList.mapM Json.getNat?,
           linkRef := ← (field value "links_ref").getStr?, relationCounts := field value "relation_counts" }

def cellIdentityCorrect (record : IndexedRecord) (ids : List String) (cell : ViewCell) : Bool :=
  if cell.kind == "node" then ids.contains cell.key && coversExactly [cell.key] cell.members &&
    cell.topic == stringField (field record "navigation_leaf_routes") cell.key
  else if cell.kind == "group" then
    match stringList (field (field record "navigation_routes") cell.key) with
    | .ok expected => coversExactly expected cell.members && cell.topic == cell.key
    | .error _ => false
  else false

def checkLinkMap (record : IndexedRecord) (ids : List String) (edges : Array Json) (view : Json) : Except String Bool := do
  if field view "link_map" == .null then return field view "link_cells" == .null
  let rows ← (field view "link_map").getArr?
  let cells ← (← (field view "link_cells").getArr?).toList.mapM parseCell
  let allMembers := cells.flatMap ViewCell.members
  let allIndices ← rows.toList.flatMapM fun row => do
    (← (field row "edge_indices").getArr?).toList.mapM Json.getNat?
  let memberOf (key id : String) : Bool :=
    cells.any fun cell => cell.key == key && cell.members.contains id
  let owned := rows.all fun row =>
    !(((field row "edge_indices").getArr?).toOption.getD #[]).isEmpty &&
    (((field row "edge_indices").getArr?).toOption.getD #[]).all fun value =>
      let index := value.getNat?.toOption.getD edges.size
      let edge := edges[index]?.getD .null
      let target := stringField edge "to"
      index < edges.size && stringField row "rel" == stringField edge "rel" &&
      memberOf (stringField row "from") (stringField edge "from") &&
      (memberOf (stringField row "to") target ||
       (!ids.contains target && stringField row "to" == "unresolved:" ++ target))
  return coversExactly ids allMembers && cells.all (cellIdentityCorrect record ids) &&
    decide ((List.range edges.size).Perm allIndices) && owned

def guardView (record : IndexedRecord) (view : Json) : Except String Json := do
  let nodes ← (field record "nodes").getObj?
  let ids := nodes.foldl (init := []) fun acc id _ => id :: acc
  let conflicts := nodes.foldl (init := []) fun acc id node =>
    if hasState node "contested" then id :: acc else acc
  let edges ← (field record "edges").getArr?
  let cells ← (← (field view "cells").getArr?).toList.mapM parseCell
  let scan ← scanRecord record
  let questions := ids.filter fun id => hasState (nodeOf record id) "question"
  let eventEntries ← (field scan "events").getObj?
  let review := eventEntries.foldl (init := []) fun acc _ event =>
    acc ++ (((field event "affected").getArr?).toOption.getD #[]).toList.filterMap
      (fun value => value.getStr?.toOption)
  let localCorrect := cells.all fun cell =>
    let relations := (cell.edgeIndices.map fun i => stringField (edges[i]?.getD .null) "rel").eraseDups
    let expectedRelations := Json.mkObj (relations.map fun rel =>
      (rel, toJson ((cell.edgeIndices.filter fun i => stringField (edges[i]?.getD .null) "rel" == rel).length)))
    cellIdentityCorrect record ids cell && cell.linkRef == "links:" ++ cell.key &&
    coversExactly (cell.members.filter conflicts.contains) cell.conflicts &&
    coversExactly (cell.members.filter questions.contains) cell.questions &&
    coversExactly (cell.members.filter review.contains) cell.attention &&
    cell.relationCounts == expectedRelations &&
    cell.edgeIndices.all fun index =>
      index < edges.size && cell.members.contains (stringField (edges[index]?.getD .null) "from")
  let countsCorrect := field view "counts" == field scan "counts"
  let declarationsAddressed := stringField view "conditions_ref" == "conditions:/"
  let eventsCorrect := field view "events" == field scan "events"
  let rawLinksCorrect := field view "links" == field record "edges"
  let linkMapCorrect ← checkLinkMap record ids edges view
  let accepted := acceptsView ids conflicts edges.size cells && localCorrect && countsCorrect && declarationsAddressed && linkMapCorrect && eventsCorrect && rawLinksCorrect
  return Json.mkObj [("accepted", toJson accepted),
    ("coverage", toJson (coversExactly ids (cells.flatMap ViewCell.members))),
    ("conflicts", toJson (keepsConflicts conflicts cells)),
    ("links", toJson (keepsLinks edges.size cells)), ("cell_ownership", toJson localCorrect),
    ("counts", toJson countsCorrect), ("conditions_addressed", toJson declarationsAddressed),
    ("link_map", toJson linkMapCorrect), ("events", toJson eventsCorrect), ("raw_links", toJson rawLinksCorrect)]

def handleIndexed (record : IndexedRecord) (request : Json) : Except String Json := do
  if stringField request "operation" == "compute" then
    let nodes ← (field record "nodes").getObj?
    let values := nodes.foldl (init := []) fun out id _ =>
      let current := currentOf record id
      (id, Json.mkObj [("value", valueJson current.value), ("role", toJson current.role),
                            ("reason", toJson current.role)]) :: out
    let dependencies := (((field request "dependencies").getArr?).toOption.getD #[]).toList.filterMap (fun j => j.getStr?.toOption)
    let predicate := field request "predicate"
    return Json.mkObj [("values", Json.mkObj values),
      ("predicate", predicateJson predicate (evaluatePredicate record dependencies predicate))]
  if stringField request "operation" == "scan" then return ← scanRecord record
  if stringField request "operation" == "guard_view" then return ← guardView record (field request "view")
  let id := stringField request "id"
  let card ← bundle record id
  let assertions ← match field request "assertions" with
    | .null => pure #[] | .arr values => pure values | _ => throw "assertions_must_be_an_array"
  let checks := assertions.map (checkAssertion record)
  return Json.mkObj [("bundle", card), ("assertion_checks", .arr checks),
    ("assertions_requested", toJson assertions.size),
    ("assertions_accepted", if assertions.isEmpty then .null
      else toJson (checks.all (fun check => field check "accepted" == .bool true)))]

def handle (request : Json) : Except String Json :=
  handleIndexed (indexRecord (field request "record")) request

end EpistemicCore

def main : IO UInt32 := do
  let input ← (← IO.getStdin).readToEnd
  let result := (Json.parse input).bind EpistemicCore.handle
  match result with
  | .error message =>
      (← IO.getStdout).putStrLn (Json.mkObj [("error", toJson message)]).compress
      return 1
  | .ok response =>
      (← IO.getStdout).putStrLn response.compress
      return if EpistemicCore.field response "assertions_accepted" == .bool false then 2 else 0
