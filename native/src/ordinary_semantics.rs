//! Ordinary-reader/v1 values and authored syntax. Legacy coercion is preserved;
//! explicit formulas use only the separately supplied, verified ordinary Lean program.
use crate::ordinary_value::py;
use crate::{
    Error, Result, ordinary_fields as F, ordinary_language as L,
    ordinary_runtime::Program,
    ordinary_value::Value as V,
    ordinary_value::{Map, field, map, text, truth},
    reasoning_runtime::{OperationalBounds, Runtime},
    require,
};
use serde_json::{Value as J, json};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::LazyLock,
};
pub(crate) static ID: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z0-9_]+)+").unwrap());
pub(crate) static CMP: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"^\s*([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z0-9_]+)+)\s*(<=|>=|==|!=|<|>)\s*(.+?)\s*$",
    )
    .unwrap()
});
pub(crate) static EXPR: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[<>=!+\-*/()]|\b(?:or|and|not)\b").unwrap());
static SECOND: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[<>=!]=?|\b(?:or|and)\b").unwrap());
static REPLACED_DAY: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r" on ([0-9]{4}-[0-9]{2}-[0-9]{2})$").unwrap());
fn s(v: &str) -> V {
    V::Text(v.into())
}
pub(crate) fn predicate_refs(v: &V) -> Vec<String> {
    if matches!(v, V::Map(_)) {
        L::legacy_references(v)
    } else {
        ID.find_iter(&if truth(v) { py(v) } else { String::new() })
            .map(|m| m.as_str().into())
            .collect()
    }
}

/// Return the unresolved replacement day, matching Python's reversal_pending helper.
pub(crate) fn reversal_pending(body: &V) -> Option<String> {
    let fields = map(body).ok()?;
    let trail = fields.get("replaced")?;
    let last = match trail {
        V::List(values) => values.last().map(py)?,
        V::Text(value) => value.clone(),
        _ => return None,
    };
    let day = REPLACED_DAY.captures(&last)?.get(1)?.as_str().to_owned();
    let reviewed = fields.get("reviewed").map(py);
    let reviewed_day = reviewed
        .as_deref()
        .map(|value| {
            value.trim_start_matches(|c: char| {
                c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
            })
        })
        .and_then(|value| value.get(..10))
        .filter(|value| crate::value::Date::new(value).is_ok());
    if reviewed_day.is_some_and(|value| value >= day.as_str()) {
        None
    } else {
        Some(day)
    }
}

pub(crate) fn predicate_of(body: &V, fields: &Map) -> V {
    let v = map(body)
        .ok()
        .and_then(|b| text(&fields["predicate"]).ok().and_then(|f| b.get(f)))
        .unwrap_or(&V::Null);
    if matches!(v, V::Map(_)) {
        v.clone()
    } else {
        s(&if truth(v) { py(v) } else { String::new() })
    }
}
fn refs(v: &V) -> Vec<String> {
    L::legacy_references(v)
}
fn unquoted(source: &str) -> String {
    // The legacy regex removes paired quotes without interpreting escapes.
    let chars: Vec<_> = source.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if ['\'', '"'].contains(&chars[i])
            && let Some(end) = chars[i + 1..].iter().position(|c| *c == chars[i])
        {
            i += end + 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}
pub fn why_undecided(pred: &V) -> String {
    if matches!(pred, V::Map(_)) {
        let tree = match L::legacy_expression_detailed(pred, true) {
            Ok(t) => t,
            Err(e) => return e.0,
        };
        let m = map(&tree).unwrap();
        let V::List(args) = &m["args"] else {
            unreachable!()
        };
        if let (Some(left), Some(right)) = (map(&args[0]).ok(), map(&args[1]).ok())
            && let (Some(V::Text(name)), Some(V::Bool(v))) = (left.get("ref"), right.get("bool"))
        {
            let op = match text(&m["op"]).unwrap() {
                "eq" => "==",
                "ne" => "!=",
                "lt" => "<",
                "le" => "<=",
                "gt" => ">",
                _ => ">=",
            };
            if !["==", "!="].contains(&op) {
                return format!("orders a truth value ({op} {v}), which is matched, never ordered");
            }
            if F::BUILTINS.contains(&name.as_str()) {
                return format!(
                    "holds a count against a truth value ({name} {op} {v}), which never matches"
                );
            }
        }
        return String::new();
    }
    let source = if truth(pred) { py(pred) } else { String::new() };
    let Some(c) = CMP.captures(&source) else {
        return "is not one comparison this reader decides (a name, an operator, one value)".into();
    };
    if SECOND.is_match(&unquoted(c[3].trim())) {
        return "is not one comparison this reader decides (a name, an operator, one value)".into();
    }
    if ["true", "false"].contains(&c[3].trim().to_lowercase().as_str()) {
        if !["==", "!="].contains(&&c[2]) {
            return format!(
                "orders a truth value ({} {}), which is matched, never ordered",
                &c[2],
                c[3].trim()
            );
        }
        if F::BUILTINS.contains(&&c[1]) {
            return format!(
                "holds a count against a truth value ({} {} {}), which never matches",
                &c[1],
                &c[2],
                c[3].trim()
            );
        }
    }
    String::new()
}
/// Python float(str(value).replace(',', '')), used only by the legacy comparison.
pub(crate) fn same_legacy(a: &V, b: &V) -> bool {
    py(a).split_whitespace().collect::<Vec<_>>() == py(b).split_whitespace().collect::<Vec<_>>()
        || crate::ordinary_domain_counts::decimal(a)
            .zip(crate::ordinary_domain_counts::decimal(b))
            .is_some_and(|(a, b)| a == b)
}
pub(crate) fn number(v: &V) -> Option<f64> {
    let source = crate::history_yaml::numeric_text(&py(v)).replace(',', "");
    let source = source.trim();
    let valid=regex::Regex::new(r"(?i)^[+-]?(?:(?:[0-9](?:_?[0-9])*)?(?:\.(?:[0-9](?:_?[0-9])*)?)?(?:e[+-]?[0-9](?:_?[0-9])*)?|inf(?:inity)?|nan)$").unwrap();
    if source.is_empty() || !valid.is_match(source) {
        return None;
    }
    source.replace('_', "").parse().ok()
}
pub(crate) fn json_value(v: &V, _depth: usize) -> Result<J> {
    v.json_value()
}
thread_local! { static FAILED_REQUESTS: std::cell::Cell<u64> = const {std::cell::Cell::new(0)}; }
pub(crate) fn failed_requests() -> u64 {
    FAILED_REQUESTS.get()
}
/// Request legacy computations without promoting the document or creating an assessment.
/// Runtime failure is returned as an unavailable result, as in expressions.compute.
pub fn compute(
    raw: &Map,
    ids: &BTreeSet<String>,
    predicate: Option<&V>,
    program: Option<&Program>,
) -> J {
    let result = (|| -> Result<J> {
        let program =
            program.ok_or_else(|| Error("ordinary expression program is not configured".into()))?;
        let mut nodes = crate::ordinary_value::compute_record(raw, ids)?.value;
        for node in nodes["nodes"].as_object_mut().unwrap().values_mut() {
            if let Some(rule) = node["body"].get_mut("rule").filter(|r| r.is_object())
                && let Ok(tree) = L::legacy_expression(&V::from_json(rule)?, false)
            {
                *rule = tree.json_value()?;
            }
        }
        let pred = predicate.map(|p| L::legacy_expression(p, true).unwrap_or_else(|_| p.clone()));
        let request = json!({"operation":"compute","record":nodes,"predicate":pred.as_ref().map(|p|json_value(p,0)).transpose()?.unwrap_or(J::Null),"dependencies":predicate.map(refs).unwrap_or_default()});
        program.request(&request, &OperationalBounds::default())
    })();
    result.unwrap_or_else(|e| {
        if program.is_some() {
            FAILED_REQUESTS.set(FAILED_REQUESTS.get().wrapping_add(1));
        }
        json!({"values":{},"predicate":{"holds_on_current_values":null,"reason":e.0},"error":e.0})
    })
}
pub fn value_of(
    raw: &Map,
    ids: &BTreeSet<String>,
    key: &str,
    program: Option<&Program>,
) -> Result<V> {
    let body = raw.get(key).unwrap_or(&V::Null);
    if map(body)
        .ok()
        .is_some_and(|m| matches!(m.get("rule"), Some(V::Map(_))))
    {
        return V::from_json(&compute(raw, ids, None, program)["values"][key]["value"]);
    }
    Ok(stored_value(body, ids, key))
}
pub(crate) fn stored_value(body: &V, ids: &BTreeSet<String>, key: &str) -> V {
    let Ok(m) = map(body) else {
        return if ids.contains(key) {
            body.clone()
        } else {
            V::Null
        };
    };
    let v = m
        .get("v")
        .filter(|v| **v != V::Null)
        .or_else(|| m.get("quoted"))
        .unwrap_or(&V::Null);
    if let V::Text(t) = v
        && EXPR.is_match(t)
        && ID.find_iter(t).any(|r| ids.contains(r.as_str()))
    {
        return V::Null;
    }
    v.clone()
}
pub fn evaluate(
    pred: &V,
    raw: &Map,
    ids: &BTreeSet<String>,
    program: Option<&Program>,
) -> Result<Option<bool>> {
    if matches!(pred, V::Map(_)) {
        if L::legacy_expression(pred, true).is_err() {
            return Ok(None);
        }
        return Ok(
            compute(raw, ids, Some(pred), program)["predicate"]["holds_on_current_values"]
                .as_bool(),
        );
    }
    let source = if truth(pred) { py(pred) } else { String::new() };
    let Some(c) = CMP.captures(&source) else {
        return Ok(None);
    };
    if !why_undecided(pred).is_empty() {
        return Ok(None);
    }
    let rhs = c[3].trim();
    let op = &c[2];
    if [&c[1], rhs].iter().any(|k| {
        raw.get(k)
            .and_then(|v| map(v).ok())
            .is_some_and(|m| matches!(m.get("rule"), Some(V::Map(_))))
    }) {
        let p = V::Map(Map::from([("expr".into(), s(&source))]));
        if L::legacy_expression(&p, true).is_err() {
            return Ok(None);
        }
        return Ok(
            compute(raw, ids, Some(&p), program)["predicate"]["holds_on_current_values"].as_bool(),
        );
    }
    let a = value_of(raw, ids, &c[1], program)?;
    if a == V::Null {
        return Ok(None);
    }
    if ["true", "false"].contains(&rhs.to_lowercase().as_str()) {
        let V::Bool(a) = a else {
            return Ok(None);
        };
        let same = a == (rhs.to_lowercase() == "true");
        return Ok(Some(if op == "==" { same } else { !same }));
    }
    let b = if ID.find(rhs).is_some_and(|m| m.as_str() == rhs) {
        value_of(raw, ids, rhs, program)?
    } else {
        s(rhs.trim_matches(['\'', '"']))
    };
    if b == V::Null || matches!(a, V::Bool(_)) != matches!(b, V::Bool(_)) {
        return Ok(None);
    }
    let answer = if let (Some(a), Some(b)) = (number(&a), number(&b)) {
        match op {
            "<" => a < b,
            ">" => a > b,
            "<=" => a <= b,
            ">=" => a >= b,
            "==" => a == b,
            _ => a != b,
        }
    } else {
        let (a, b) = (py(&a), py(&b));
        match op {
            "<" => a < b,
            ">" => a > b,
            "<=" => a <= b,
            ">=" => a >= b,
            "==" => a == b,
            _ => a != b,
        }
    };
    Ok(Some(answer))
}
#[derive(Clone, Debug)]
pub(crate) struct PredicateEvaluation {
    pub(crate) holds: Option<bool>,
    pub(crate) error: String,
}

#[derive(Debug, Default)]
struct PredicateBatch {
    structured: BTreeMap<String, PredicateEvaluation>,
    legacy: BTreeMap<String, PredicateEvaluation>,
}

#[derive(Debug, Default)]
pub(crate) struct EvaluationCache {
    // Opening, flags, attention and check all ask about the same immutable world.
    // Scan its structured falsifiers once instead of launching the full program
    // again from every surface and for every judgment.
    predicates: OnceCell<PredicateBatch>,
    focused: bool,
    values: std::cell::RefCell<BTreeMap<String, J>>,
    individual_predicates: std::cell::RefCell<BTreeMap<String, PredicateEvaluation>>,
}

pub(crate) type SharedEvaluation = Rc<EvaluationCache>;

impl EvaluationCache {
    pub(crate) fn calculation(&self, id: &str) -> Option<J> {
        self.values.borrow().get(id).cloned()
    }
}

fn predicate_key(pred: &V) -> Result<String> {
    let normalized = if matches!(pred, V::Map(_)) {
        L::legacy_expression(pred, true).unwrap_or_else(|_| pred.clone())
    } else {
        pred.clone()
    };
    Ok(serde_json::to_string(&json_value(&normalized, 0)?)?)
}

pub struct Reader<'a> {
    pub(crate) document: V,
    pub(crate) fields: Map,
    pub(crate) raw: Map,
    pub(crate) ids: BTreeSet<String>,
    pub(crate) hypotheses: Map,
    pub(crate) knowledge_conflicts: BTreeSet<String>,
    pub(crate) runtime: Option<&'a Runtime>,
    pub(crate) evaluation: SharedEvaluation,
}
impl<'a> Reader<'a> {
    /// Followups retain source-only records even when no judgment field roles
    /// can be inferred, matching the legacy graph reader's explicit fallback.
    pub(crate) fn for_followups(document: &V, runtime: Option<&'a Runtime>) -> Result<Self> {
        if let Some(fields) = Self::roles(document)? {
            return Self::with_roles(document, fields, runtime);
        }
        let raw = F::collections(document)?
            .into_values()
            .flatten()
            .collect::<Map>();
        let keys = raw
            .values()
            .filter_map(|v| map(v).ok())
            .flat_map(|m| m.keys())
            .collect::<BTreeSet<_>>();
        let mut suffix = 0usize;
        let role = loop {
            let key = format!("__followup_unassigned_role_{suffix}");
            if !keys.contains(&key) {
                break key;
            }
            suffix += 1;
        };
        let fields = ["deps", "snapshot", "predicate"]
            .into_iter()
            .map(|name| (name.to_owned(), s(&role)))
            .collect();
        let mut reader = Self {
            document: document.clone(),
            fields,
            ids: raw.keys().cloned().collect(),
            raw,
            hypotheses: Map::new(),
            knowledge_conflicts: BTreeSet::new(),
            runtime,
            evaluation: Rc::new(EvaluationCache::default()),
        };
        let builtins = crate::ordinary_domain_counts::builtins(&reader)?;
        reader.raw.extend(builtins);
        reader.evaluation = Rc::new(EvaluationCache::default());
        Ok(reader)
    }

    /// A record whose field roles cannot be read is refused with the reader's account of
    /// why, so the person holding it has something to act on.
    pub fn new(document: &V, runtime: Option<&'a Runtime>) -> Result<Self> {
        let fields = Self::roles(document)?.ok_or_else(|| F::unreadable(document))?;
        Self::with_roles(document, fields, runtime)
    }

    pub(crate) fn inputs(document: &V, runtime: Option<&'a Runtime>) -> Result<Self> {
        let fields = Self::roles(document)?.ok_or_else(|| F::unreadable(document))?;
        Self::inputs_with_roles(document, fields, runtime)
    }

    pub(crate) fn prepare_search(&mut self, counts: bool, focused: bool) -> Result<()> {
        self.evaluation = Rc::new(EvaluationCache {
            focused,
            ..Default::default()
        });
        if counts {
            let counts = crate::ordinary_domain_counts::builtins(self)?;
            self.raw.extend(counts);
            self.evaluation = Rc::new(EvaluationCache {
                focused,
                ..Default::default()
            });
        }
        Ok(())
    }

    /// The field roles of an ordinary record, or none when they cannot be read.
    fn roles(document: &V) -> Result<Option<Map>> {
        require(
            map(&F::capabilities(document, None)?)?["profile"] == s("ordinary-reader/v1"),
            "ordinary_reader_requires_ordinary_profile",
        )?;
        Ok(F::semantic_roles(document)?
            .map(|(_, fields)| fields)
            .filter(|fields| !fields.is_empty()))
    }

    fn with_roles(document: &V, fields: Map, runtime: Option<&'a Runtime>) -> Result<Self> {
        let mut reader = Self::inputs_with_roles(document, fields, runtime)?;
        let builtins = crate::ordinary_domain_counts::builtins(&reader)?;
        reader.raw.extend(builtins);
        reader.evaluation = Rc::new(EvaluationCache::default());
        Ok(reader)
    }
    fn inputs_with_roles(document: &V, fields: Map, runtime: Option<&'a Runtime>) -> Result<Self> {
        let raw = map(document)?
            .iter()
            .filter(|(k, _)| !["meta", "schema", "record", "also"].contains(&k.as_str()))
            .filter_map(|(_, v)| map(v).ok())
            .flat_map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())))
            .collect::<Map>();
        let mut ids = F::collections(document)?
            .values()
            .flat_map(|m| m.keys().cloned())
            .collect::<BTreeSet<_>>();
        for body in raw.values() {
            if let Ok(body) = map(body) {
                for value in body.values() {
                    let mentions = match value {
                        V::Text(_) => predicate_refs(value),
                        V::List(a) => a
                            .iter()
                            .filter(|v| matches!(v, V::Text(_)))
                            .flat_map(predicate_refs)
                            .collect(),
                        V::Map(m) => {
                            let rs = refs(value);
                            if !rs.is_empty() {
                                rs
                            } else {
                                m.keys().flat_map(|k| predicate_refs(&s(k))).collect()
                            }
                        }
                        _ => vec![],
                    };
                    ids.extend(
                        mentions
                            .into_iter()
                            .filter(|k| F::BUILTINS.contains(&k.as_str())),
                    );
                }
            }
        }
        Ok(Self {
            document: document.clone(),
            fields,
            raw,
            ids,
            hypotheses: Map::new(),
            knowledge_conflicts: BTreeSet::new(),
            runtime,
            evaluation: Rc::new(EvaluationCache::default()),
        })
    }
    /// Supply already captured hypothesis documents and conflict IDs explicitly.
    /// These affect reader counters/guards; they never activate accepted history.
    pub fn with_layers(
        mut self,
        hypotheses: Map,
        knowledge_conflicts: BTreeSet<String>,
    ) -> Result<Self> {
        for h in hypotheses.values() {
            let h = map(h)?;
            if !h.get("error").is_some_and(truth) {
                let doc = field(h, "document")?;
                // A physical hypothesis may contain only one collection and
                // inherit the base record's field roles, as the legacy reader
                // does. Explicit roles are still validated when present.
                if F::semantic_roles(doc)?.is_none() {
                    F::collections(doc)?;
                }
            }
        }
        self.hypotheses = hypotheses;
        self.knowledge_conflicts = knowledge_conflicts;
        self.raw.retain(|k, _| !F::BUILTINS.contains(&k.as_str()));
        self.evaluation = Rc::new(EvaluationCache::default());
        let builtins = crate::ordinary_domain_counts::builtins(&self)?;
        self.raw.extend(builtins);
        self.evaluation = Rc::new(EvaluationCache::default());
        Ok(self)
    }
    pub(crate) fn program(&self) -> Option<&Program> {
        self.runtime.and_then(Runtime::ordinary_program)
    }
    pub(crate) fn invalidate_evaluation(&mut self) {
        self.evaluation = Rc::new(EvaluationCache::default());
    }
    pub fn fields(&self) -> &Map {
        &self.fields
    }
    pub fn raw(&self) -> &Map {
        &self.raw
    }
    pub fn value(&self, key: &str) -> Result<V> {
        let body = self.raw.get(key).unwrap_or(&V::Null);
        if map(body)
            .ok()
            .is_some_and(|m| matches!(m.get("rule"), Some(V::Map(_))))
        {
            return V::from_json(&self.calculation(key)["value"]);
        }
        Ok(stored_value(body, &self.ids, key))
    }
    pub(crate) fn calculation(&self, id: &str) -> J {
        if let Some(result) = self.evaluation.calculation(id) {
            return result;
        }
        let computed = if self.evaluation.focused {
            let (raw, ids) = crate::search_dependencies::calculation_inputs(
                &self.raw,
                &self.ids,
                vec![id.to_owned()],
            );
            compute(&raw, &ids, None, self.program())
        } else {
            compute(&self.raw, &self.ids, None, self.program())
        };
        if let Some(values) = computed["values"].as_object() {
            let mut cached = self.evaluation.values.borrow_mut();
            cached.extend(values.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        self.evaluation.values.borrow().get(id).cloned().unwrap_or_else(||
            json!({"value":null,"reason":computed.get("error").cloned().unwrap_or(json!("unavailable"))}))
    }
    pub fn predicate(&self, pred: &V) -> Result<Option<bool>> {
        if let Some(result) = self.cached_predicate(pred) {
            return Ok(result.holds);
        }
        if let Some(expression) = self.derived_comparison(pred)
            && why_undecided(pred).is_empty()
            && let Some(result) = self.legacy_predicate(&expression)
        {
            return Ok(result.holds);
        }
        evaluate(pred, &self.raw, &self.ids, self.program())
    }

    /// The legacy evaluator delegates a text comparison to the ordinary
    /// program when an operand is a rule. Use that same expression in a batch.
    fn derived_comparison(&self, pred: &V) -> Option<V> {
        let V::Text(source) = pred else { return None };
        let parts = CMP.captures(source)?;
        let derived = [&parts[1], parts[3].trim()].iter().any(|id| {
            self.raw
                .get(id)
                .and_then(|v| map(v).ok())
                .is_some_and(|m| matches!(m.get("rule"), Some(V::Map(_))))
        });
        if !derived {
            return None;
        }
        let expression = V::Map(Map::from([("expr".into(), pred.clone())]));
        L::legacy_expression(&expression, true)
            .ok()
            .map(|_| expression)
    }

    pub(crate) fn cached_predicate(&self, pred: &V) -> Option<PredicateEvaluation> {
        if !matches!(pred, V::Map(_)) {
            return None;
        }
        let program = self.program()?;
        if self.evaluation.focused {
            let key = predicate_key(pred).ok()?;
            if let Some(result) = self.evaluation.individual_predicates.borrow().get(&key) {
                return Some(result.clone());
            }
            let (raw, ids) =
                crate::search_dependencies::calculation_inputs(&self.raw, &self.ids, refs(pred));
            let result = compute(&raw, &ids, Some(pred), Some(program));
            let value = PredicateEvaluation {
                holds: result["predicate"]["holds_on_current_values"].as_bool(),
                error: result["error"].as_str().unwrap_or("").to_owned(),
            };
            self.evaluation
                .individual_predicates
                .borrow_mut()
                .insert(key, value.clone());
            return Some(value);
        }
        let outcomes = self
            .evaluation
            .predicates
            .get_or_init(|| self.predicate_batch(program));
        outcomes.structured.get(&predicate_key(pred).ok()?).cloned()
    }

    pub(crate) fn legacy_predicate(&self, expression: &V) -> Option<PredicateEvaluation> {
        if self.evaluation.focused {
            return self.cached_predicate(expression);
        }
        let program = self.program()?;
        let batch = self
            .evaluation
            .predicates
            .get_or_init(|| self.predicate_batch(program));
        let key = predicate_key(expression).ok()?;
        if let Some(value) = batch.legacy.get(&key) {
            return Some(value.clone());
        }
        if let Some(value) = self.evaluation.individual_predicates.borrow().get(&key) {
            return Some(value.clone());
        }
        // No declaring judgment can supply this result. Run the original
        // compute request with its parsed references and retain only success.
        let value = self.single_predicate(program, expression);
        if value.error.is_empty() {
            self.evaluation
                .individual_predicates
                .borrow_mut()
                .insert(key, value.clone());
        }
        Some(value)
    }

    fn single_predicate(&self, program: &Program, pred: &V) -> PredicateEvaluation {
        let result = compute(&self.raw, &self.ids, Some(pred), Some(program));
        PredicateEvaluation {
            holds: result["predicate"]["holds_on_current_values"].as_bool(),
            error: result["error"].as_str().unwrap_or("").to_owned(),
        }
    }

    fn predicate_batch(&self, program: &Program) -> PredicateBatch {
        let predicates = self
            .raw
            .iter()
            .filter_map(|(id, body)| {
                let fields = map(body).ok()?;
                fields
                    .contains_key(text(&self.fields["deps"]).ok()?)
                    .then(|| {
                        let pred = predicate_of(body, &self.fields);
                        if matches!(pred, V::Map(_)) {
                            Some((id.clone(), pred, false))
                        } else {
                            let expression = self.derived_comparison(&pred)?;
                            let V::List(declared) = fields.get(text(&self.fields["deps"]).ok()?)?
                            else {
                                return None;
                            };
                            // The scan uses declared dependencies. Its value matches
                            // standalone compute only if every operand is declared.
                            refs(&expression)
                                .iter()
                                .all(|r| declared.contains(&s(r)))
                                .then_some((id.clone(), expression, true))
                        }
                    })
                    .flatten()
            })
            .collect::<Vec<_>>();
        if predicates.is_empty() {
            return PredicateBatch::default();
        }
        let legacy = predicates
            .iter()
            .filter(|(_, _, legacy)| *legacy)
            .map(|(id, expression, _)| (id.as_str(), expression))
            .collect::<BTreeMap<_, _>>();
        let evaluated = (|| -> Result<J> {
            let mut record = crate::ordinary_value::compute_record(&self.raw, &self.ids)?.value;
            let nodes = record["nodes"]
                .as_object_mut()
                .ok_or_else(|| Error("invalid ordinary batch graph".into()))?;
            let assessment_fields = json_value(&V::Map(self.fields.clone()), 0)?;
            let dependency_field = text(&self.fields["deps"])?;
            let mut edges = Vec::new();
            for (id, node) in nodes.iter_mut() {
                let body = node["body"].clone();
                let judgment = body
                    .as_object()
                    .is_some_and(|body| body.contains_key(dependency_field));
                node["kind"] = json!(if judgment { "judgment" } else { "entry" });
                node["states"] = json!(if self.knowledge_conflicts.contains(id) {
                    vec!["contested"]
                } else {
                    Vec::<&str>::new()
                });
                if !judgment {
                    continue;
                }
                let mut assessed = body.clone();
                for (role, canonical) in [
                    ("deps", "rests_on"),
                    ("snapshot", "seen"),
                    ("predicate", "wrong_if"),
                ] {
                    if let Some(field) = self.fields.get(role).and_then(|value| text(value).ok()) {
                        assessed[canonical] = body.get(field).cloned().unwrap_or(J::Null);
                    }
                }
                if let Some(expression) = legacy.get(id.as_str()) {
                    assessed["wrong_if"] = json_value(expression, 0)?;
                }
                node["assessment_body"] = assessed;
                node["assessment_fields"] = assessment_fields.clone();
                for dependency in body
                    .get(dependency_field)
                    .and_then(J::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(J::as_str)
                {
                    edges.push(json!({"from":id,"rel":"rests_on","to":dependency}));
                }
            }
            record["edges"] = json!(edges);
            record["project_context"] = json!("ordinary-reader-batch");
            program.scan(&record, &OperationalBounds::default())
        })();
        let mut outcomes = PredicateBatch::default();
        let mut save = |pred: &V, legacy: bool, result| {
            if let Ok(key) = predicate_key(pred) {
                let values = if legacy {
                    &mut outcomes.legacy
                } else {
                    &mut outcomes.structured
                };
                values.insert(key, result);
            }
        };
        match evaluated {
            Ok(scan) => {
                for (id, pred, legacy) in predicates {
                    let executable = &scan["conditions"][&id]["executable"];
                    let result =
                        if executable.is_object() && executable["reason"] != "assessment_error" {
                            PredicateEvaluation {
                                holds: executable["holds_on_current_values"].as_bool(),
                                error: executable["error"].as_str().unwrap_or("").to_owned(),
                            }
                        } else {
                            self.single_predicate(program, &pred)
                        };
                    save(&pred, legacy, result);
                }
            }
            Err(_) => {
                for (_, pred, legacy) in predicates {
                    save(&pred, legacy, self.single_predicate(program, &pred));
                }
            }
        }
        outcomes
    }
}

/// The base with the named hypotheses' entries laid over it by id, each hypothesis's
/// collections in the order its own file holds them.
pub(crate) fn layer(base: &V, groups: &V, names: &[String]) -> Result<V> {
    let mut doc = base.clone();
    for name in names {
        let group = map(field(map(groups)?, name)?)?;
        crate::require(
            !group.get("error").is_some_and(truth),
            "unresolved_history_hypothesis",
        )?;
        let hypothesis = field(group, "doc")?;
        let mut collections = F::collections(hypothesis)?;
        let in_order = map(hypothesis)?
            .keys()
            .filter_map(|collection| collections.remove_entry(collection))
            .collect::<Vec<_>>();
        for (collection, members) in in_order {
            for id in members.keys() {
                for (other, values) in crate::ordinary_value::map_mut(&mut doc)?.iter_mut() {
                    if other != &collection
                        && let V::Map(values) = values
                    {
                        values.remove(id);
                    }
                }
            }
            let target = crate::ordinary_value::map_mut(&mut doc)?
                .entry(collection)
                .or_insert_with(|| V::Map(Map::new()));
            if !matches!(target, V::Map(_)) {
                *target = V::Map(Map::new());
            }
            crate::ordinary_value::map_mut(target)?.extend(members);
        }
    }
    Ok(doc)
}
/// Why the base cannot be read under a hypothesis, on one line of at most 160
/// characters beside the other findings.
pub(crate) fn layer_failure(failure: &Error) -> String {
    failure
        .0
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}
pub(crate) fn arrangement(reader: &Reader<'_>, body: &V) -> bool {
    let Ok(m) = map(body) else { return false };
    let dep = text(&reader.fields["deps"]).unwrap_or("");
    let Some(V::List(deps)) = m.get(dep) else {
        return false;
    };
    if deps.is_empty() || !deps.iter().all(|v| matches!(v, V::Text(_))) {
        return false;
    }
    let names = deps.iter().filter_map(|v| text(v).ok()).collect::<Vec<_>>();
    let pred = m
        .get(text(&reader.fields["predicate"]).unwrap_or(""))
        .unwrap_or(&V::Null);
    let refs = predicate_refs(pred);
    names.iter().any(|id| {
        reader
            .raw
            .get(id)
            .and_then(|v| map(v).ok())
            .and_then(|v| v.get("asked"))
            .is_some_and(truth)
    }) && (names.iter().any(|id| F::BUILTINS.contains(id))
        || refs.iter().any(|id| F::BUILTINS.contains(&id.as_str())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ordinary_value::{Map, NonFiniteFloat};

    #[cfg(unix)]
    #[test]
    fn structured_and_legacy_rule_comparisons_share_one_batch_evaluation() {
        let counter = tempfile::tempdir().unwrap();
        let counter_path = counter.path().join("calls");
        let response = serde_json::json!({
            "counts": {},
            "events": {},
            "conditions": {
                "d.one": {"executable": {"holds_on_current_values": true}},
                "d.two": {"executable": {"holds_on_current_values": false}},
                "d.legacy": {"executable": {"holds_on_current_values": true}}
            },
            "assessments": [],
            "errors": []
        })
        .to_string();
        let script = format!(
            "#!/bin/sh\nprintf x >> '{}'\nprintf '%s' '{}'\n",
            counter_path.display(),
            response
        );
        let (_program_dir, program) = crate::ordinary_runtime::scripted_program(script.as_bytes());
        let runtime_cache = tempfile::tempdir().unwrap();
        let runtime = crate::history_authoring::tests::runtime(runtime_cache.path())
            .with_ordinary_program(program);
        let document = V::from_json(&serde_json::json!({
            "schema": {"deps":"rests_on","snapshot":"seen","predicate":"wrong_if"},
            "known": {"p.value":{"v":5}, "p.derived":{"rule":{"expr":"p.value + 1"}}},
            "judgments": {
                "d.one": {"verdict":"one","rests_on":["p.value"],"seen":{"p.value":5},"wrong_if":{"expr":"p.value > 3"}},
                "d.two": {"verdict":"two","rests_on":["p.value"],"seen":{"p.value":5},"wrong_if":{"expr":"p.value < 3"}},
                "d.legacy": {"verdict":"three","rests_on":["p.derived"],"seen":{"p.derived":6},"wrong_if":"p.derived > 5"}
            }
        }))
        .unwrap();
        let reader = Reader::new(&document, Some(&runtime)).unwrap();
        let one = predicate_of(&reader.raw["d.one"], &reader.fields);
        let legacy = predicate_of(&reader.raw["d.legacy"], &reader.fields);
        assert_eq!(reader.predicate(&legacy).unwrap(), Some(true));
        let two = predicate_of(&reader.raw["d.two"], &reader.fields);

        assert_eq!(reader.predicate(&one).unwrap(), Some(true));
        assert_eq!(reader.predicate(&two).unwrap(), Some(false));
        assert_eq!(reader.predicate(&one).unwrap(), Some(true));
        assert_eq!(std::fs::read_to_string(counter_path).unwrap(), "x");
    }

    #[test]
    fn legacy_rule_comparisons_keep_the_standalone_result_with_missing_declarations() {
        let cache = tempfile::tempdir().unwrap();
        let runtime = crate::history_authoring::tests::runtime(cache.path())
            .with_ordinary_program(crate::ordinary_reader::tests::program());
        let mut authored = json!({
            "schema": {"deps":"rests_on", "snapshot":"seen", "predicate":"wrong_if"},
            "known": {"p.a":{"v":1}, "p.total":{"rule":{"expr":"p.a + 2"}}},
            "judgments": {
                "d.declared":{"verdict":"one","rests_on":["p.total"],"seen":{},"wrong_if":"p.total > 2"},
                "d.missing":{"verdict":"two","rests_on":["p.a"],"seen":{},"wrong_if":"p.total > 2"}
            }
        });
        for declared in [true, false] {
            authored["judgments"]["d.declared"]["rests_on"] = if declared {
                json!(["p.total"])
            } else {
                json!(["p.a"])
            };
            let document = V::from_json(&authored).unwrap();
            let reader = Reader::new(&document, Some(&runtime)).unwrap();
            let pred = predicate_of(&reader.raw["d.missing"], &reader.fields);
            assert_eq!(reader.predicate(&pred).unwrap(), Some(true));
            assert_eq!(
                crate::ordinary_findings::condition(&reader, &pred).unwrap(),
                (String::new(), Some(true))
            );
            assert_eq!(
                reader.predicate(&pred).unwrap(),
                evaluate(&pred, &reader.raw, &reader.ids, reader.program()).unwrap()
            );
        }
        authored["judgments"]["d.declared"]["wrong_if"] = json!({"expr":"p.total > 2"});
        let document = V::from_json(&authored).unwrap();
        let reader = Reader::new(&document, Some(&runtime)).unwrap();
        let structured = predicate_of(&reader.raw["d.declared"], &reader.fields);
        let legacy = predicate_of(&reader.raw["d.missing"], &reader.fields);
        assert_eq!(reader.predicate(&structured).unwrap(), None);
        assert_eq!(reader.predicate(&legacy).unwrap(), Some(true));
    }

    #[test]
    fn source_nonfinite_plain_comparisons_and_derivative_calculations_match_python() {
        let program = crate::ordinary_reader::tests::program();
        for (kind, eq, greater) in [
            (NonFiniteFloat::NaN, false, false),
            (NonFiniteFloat::PositiveInfinity, true, true),
            (NonFiniteFloat::NegativeInfinity, true, false),
        ] {
            let source = V::Map(Map::from([
                ("v".into(), V::NonFinite(kind)),
                (
                    "quoted".into(),
                    V::from_json(&serde_json::json!(99)).unwrap(),
                ),
            ]));
            let raw = Map::from([("p.value".into(), source.clone())]);
            let ids = BTreeSet::from(["p.value".into()]);
            assert_eq!(
                value_of(&raw, &ids, "p.value", Some(&program)).unwrap(),
                V::NonFinite(kind)
            );
            for (expression, expected) in [
                ("p.value == p.value", eq),
                ("p.value != p.value", !eq),
                ("p.value > 0", greater),
            ] {
                assert_eq!(
                    evaluate(&s(expression), &raw, &ids, Some(&program)).unwrap(),
                    Some(expected)
                );
            }
            let result = compute(
                &raw,
                &ids,
                Some(&V::Map(Map::from([("expr".into(), s("p.value > 0"))]))),
                Some(&program),
            );
            assert_eq!(result["values"]["p.value"]["role"], "unavailable");
            assert!(result["values"]["p.value"]["value"].is_null());
            assert!(result["predicate"]["holds_on_current_values"].is_null());
            assert_eq!(raw["p.value"], source);
            let mut rule = map(&source).unwrap().clone();
            rule.insert("rule".into(), V::Map(Map::from([("num".into(), s("42"))])));
            assert_eq!(
                compute(
                    &Map::from([("p.value".into(), V::Map(rule))]),
                    &ids,
                    None,
                    Some(&program)
                )["values"]["p.value"]["value"],
                42
            );
        }
    }
}
