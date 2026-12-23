//! Loops whose Float checks wait until a stretch of iterations is done.
//!
//! A Float that overflowed stays non-finite through `+ - *`, through the
//! numerator of `/`, and in a list slot that is only ever updated from its
//! own value. So a loop that does nothing but such arithmetic need not
//! check each result: it runs a stretch of iterations (a *region*)
//! unchecked, then looks at the few places a non-finite value must have
//! ended up in. When one is there, or when anything else in the stretch
//! would have failed (an index, an Int overflow, the square root of a
//! negative number), the variables and lists the stretch wrote are put back
//! as they were and the ordinary checked loop runs from there: it fails at
//! the operation and line olang fails at.
//!
//! What makes that sound:
//!
//! - A region shows nothing and calls nothing. Its loops are counted
//!   `for`s (and the `while` it may be the body of), its values scalars,
//!   its writes scalar locals and the elements of lists held in locals.
//! - Every value that may be non-finite is *owed* a check (`owed`) until it
//!   is checked or has flowed, by an operation that keeps it non-finite,
//!   into another owed place. A value about to be overwritten, or whose
//!   scope ends, while still owed is checked there.
//! - A value used in a way that can lose it (a divisor, a comparison, a
//!   conversion) stays owed. The branch taken on it may then differ from
//!   olang's, which is harmless: nothing is seen, every index is still
//!   checked, and the stretch is thrown away in the end.
//! - A stretch is bounded in iterations, nested loops included, so a loop
//!   that would fail early but otherwise run for ever still fails.
//!
//! The same source loop is therefore written twice, the region first. A
//! region thrown away though the checked loop then found nothing wrong
//! (a nested loop too long for the bound) is not tried again.

use super::*;

/// The most iterations of its loop one stretch runs.
const STRETCH: i64 = 4096;
/// The iterations of nested loops after which a stretch ends, and the
/// number past that at which one iteration of the region's loop is too
/// long for it.
const NESTED: i64 = 1 << 22;
const NESTED_OVER: i64 = 1 << 26;
/// The list slots a region may keep copies of (`ol_kept` in olang_rt.h).
const KEPT: i64 = 512;

/// A scalar value in a region: C without side effects.
struct Val {
    c: String,
    /// The owed names this is non-finite with, whenever they are.
    keeps: BTreeSet<String>,
    /// Its own last operations may have made it non-finite.
    fresh: bool,
    /// Never below zero (it may be NaN).
    nonneg: bool,
}

impl Val {
    fn plain(c: impl Into<String>) -> Val {
        Val {
            c: c.into(),
            keeps: BTreeSet::new(),
            fresh: false,
            nonneg: false,
        }
    }
}

/// What is known of the region's Floats at one point of its code.
#[derive(Clone, Default)]
struct Known {
    /// The names still owed a check, with the C depth each is declared at
    /// (0 for the function's variables).
    owed: std::collections::BTreeMap<String, usize>,
    nonneg: BTreeSet<String>,
}

struct Region {
    redo: String,
    /// Written lists whose every write keeps the slot's old value
    /// non-finite: looked through once, when a stretch ends.
    sticky: BTreeSet<VarId>,
    /// The Floats a loop of the region writes only from their own values:
    /// owed from turn to turn, not checked in between.
    carried: BTreeSet<String>,
    known: Known,
    /// The name of the nested iterations left, when they are counted.
    budget: String,
    counts_nested: bool,
}

/// The loop a region is made from.
pub(super) enum Loop<'e> {
    While(&'e Expr, &'e Expr),
    For {
        var: VarId,
        start: &'e Expr,
        end: &'e Expr,
        s: &'e str,
        en: &'e str,
        inclusive: bool,
        body: &'e Expr,
    },
}

impl FnGen<'_, '_> {
    /// Writes `l` as a region followed by `checked` (the ordinary loop, from
    /// the start it is given), or returns false having written nothing.
    pub(super) fn region(
        &mut self,
        l: &Loop,
        checked: impl FnOnce(&mut Self, Option<&str>),
    ) -> bool {
        if self.checked_copy {
            return false;
        }
        let (body, whole): (&Expr, Vec<&Expr>) = match l {
            Loop::While(c, b) => (b, vec![c, b]),
            Loop::For { body, .. } => (body, vec![body]),
        };
        let mut facts = Facts::default();
        for e in &whole {
            facts.gather(e);
        }
        let Some(shape) = self.region_shape(&facts) else {
            return false;
        };
        // Nothing may wait from before: both copies start from here.
        self.flush_all();
        let (mark, tmp, depth, line) = (self.body.len(), self.tmp, self.depth, self.line);
        let (ranges, proven) = (self.ranges.clone(), self.proven.clone());
        if self.region_copies(l, &whole, body, &facts, shape).is_none() {
            self.body.truncate(mark);
            self.line = line;
            self.tmp = tmp;
            self.depth = depth;
            self.ranges = ranges;
            self.proven = proven;
            return false;
        }
        let id = tmp + 1;
        match l {
            Loop::While(..) => {
                self.emit_raw(format!("if (!fdone{id}) {{"));
                self.depth += 1;
                checked(self, None);
            }
            Loop::For { en, inclusive, .. } => {
                let more = if *inclusive { "<=" } else { "<" };
                self.emit_raw(format!("if (fat{id} {more} {en}) {{"));
                self.depth += 1;
                checked(self, Some(&format!("fat{id}")));
            }
        }
        // Here the checked loop ended without an error, so whatever sent
        // the region back was no failure of the program's.
        self.emit(format!("if (fback{id}) foff{id} = true;"));
        self.depth -= 1;
        self.emit("}");
        true
    }

    /// The lists a region over `facts` keeps copies of and those it looks
    /// through, or None when the loop cannot gain from one.
    fn region_shape(&self, facts: &Facts) -> Option<(Vec<VarId>, BTreeSet<VarId>)> {
        let mut kept = Vec::new();
        let mut sticky = BTreeSet::new();
        for (&list, &keeps) in &facts.list_writes {
            // Written in place through locals, or not at all.
            self.hoisted.get(&list)?;
            let Ty::List(et) = &self.inst.vars[list] else {
                return None;
            };
            match **et {
                Ty::Float if keeps => {
                    sticky.insert(list);
                }
                Ty::Float | Ty::Int | Ty::Bool | Ty::Bit => {}
                _ => return None,
            }
            // A list only written needs no copy: the checked loop writes
            // the same slots again.
            if facts.list_reads.contains(&list) {
                if **et == Ty::Bit {
                    return None;
                }
                kept.push(list);
            }
        }
        let gathers = facts
            .stores
            .iter()
            .any(|(p, &keeps)| keeps && self.place(*p).1 == Ty::Float);
        // Within nested loops a check put off to the end of an iteration
        // still covers the several before it.
        let nested = facts.nested && facts.stores.keys().any(|p| self.place(*p).1 == Ty::Float);
        (gathers || nested || !sticky.is_empty()).then_some((kept, sticky))
    }

    fn region_copies(
        &mut self,
        l: &Loop,
        whole: &[&Expr],
        body: &Expr,
        facts: &Facts,
        (kept, sticky): (Vec<VarId>, BTreeSet<VarId>),
    ) -> Option<()> {
        self.tmp += 1;
        let id = self.tmp;
        let redo = format!("fredo{id}");
        let mut r = Region {
            redo: redo.clone(),
            sticky,
            carried: BTreeSet::new(),
            known: Known::default(),
            budget: format!("fleft{id}"),
            counts_nested: false,
        };
        // The scalars to put back: those a stretch writes that outlive an
        // iteration. One with all its stores inside the loop is a `let` of
        // the loop's body, stored again before it is read.
        let p = self.g.p;
        let func = self.inst.func.map_or(&p.main, |f| &p.funcs[f]);
        let mut all_stores = HashMap::new();
        count_stores(&func.body, &mut all_stores);
        let mut in_loop = HashMap::new();
        for e in whole {
            count_stores(e, &mut in_loop);
        }
        let mut scalars = Vec::new();
        for (p, n) in &in_loop {
            let (name, ty) = self.place(*p);
            if !matches!(ty, Ty::Int | Ty::Float | Ty::Bool) {
                return None;
            }
            if all_stores.get(p) != Some(n) {
                scalars.push((name, ty));
            }
        }
        scalars.sort_by(|a, b| a.0.cmp(&b.0));

        // When the region may run at all.
        let mut tests = vec![format!("!foff{id}")];
        let slots: Vec<String> = kept.iter().map(|v| self.hoisted[v].1.clone()).collect();
        let nested = facts.nested;
        let mut proved = Vec::new();
        let mut loop_var = None;
        match l {
            Loop::While(..) => {
                if !slots.is_empty() {
                    let most = if nested { KEPT } else { KEPT / 8 };
                    tests.push(format!("{} <= {most}", slots.join(" + ")));
                }
            }
            Loop::For {
                var,
                start,
                end,
                s,
                en,
                inclusive,
                body,
            } => {
                if *inclusive {
                    tests.push(format!("{en} < INT64_MAX"));
                }
                let range = self.loop_range(start, end, *inclusive);
                self.ranges.insert(*var, range);
                loop_var = Some(*var);
                proved = self.counted_shapes(*var, body, s, en, *inclusive);
                if !proved.is_empty() {
                    tests.push(format!("{s} >= 0"));
                    tests.extend(proved.iter().map(|(_, t)| t.clone()));
                }
                if !slots.is_empty() {
                    // Copying the lists must cost little beside the loop.
                    let sum = slots.join(" + ");
                    let per = if nested { 8 } else { 1 };
                    tests.push(format!(
                        "{s} < {en} && {sum} <= {KEPT} && ({sum}) / {per} <= ({en}) / 2 - ({s}) / 2"
                    ));
                }
                for (shape, _) in &proved {
                    self.proven.insert((*shape, *var));
                }
            }
        }
        let written = self.region_stretch(l, body, facts, &mut r, id, &tests, &scalars, &kept);
        if let Some(var) = loop_var {
            for (shape, _) in &proved {
                self.proven.remove(&(*shape, var));
            }
            self.ranges.remove(&var);
        }
        written
    }

    #[allow(clippy::too_many_arguments)]
    fn region_stretch(
        &mut self,
        l: &Loop,
        body: &Expr,
        facts: &Facts,
        r: &mut Region,
        id: usize,
        tests: &[String],
        scalars: &[(String, Ty)],
        kept: &[VarId],
    ) -> Option<()> {
        self.emit_raw(format!("static bool foff{id} = false;"));
        self.emit_raw(format!("bool fback{id} = false;"));
        match l {
            Loop::While(..) => {
                self.emit_raw(format!("bool fdone{id} = false;"));
                self.emit_raw(format!("if ({}) for (;;) {{", tests.join(" && ")));
            }
            Loop::For {
                s, en, inclusive, ..
            } => {
                self.emit_raw(format!("int64_t fat{id} = {s};"));
                let more = if *inclusive { "<=" } else { "<" };
                self.emit_raw(format!(
                    "if ({}) while (fat{id} {more} {en}) {{",
                    tests.join(" && ")
                ));
            }
        }
        self.depth += 1;
        for (name, ty) in scalars {
            self.emit_raw(format!("const {} fwas{id}_{name} = {name};", cty(ty)));
        }
        let mut at = String::from("ol_kept");
        let mut copies = Vec::new();
        for v in kept {
            let (d, n) = self.hoisted[v].clone();
            self.emit_raw(format!("memcpy({at}, {d}, sizeof(ol_slot) * (size_t){n});"));
            copies.push(format!("memcpy({d}, {at}, sizeof(ol_slot) * (size_t){n});"));
            at = format!("{at} + {n}");
        }
        let budget_at = self.body.len();
        let ended = match l {
            Loop::While(cond, _) => {
                self.emit_raw(format!(
                    "for (int64_t fk{id} = 0; fk{id} < {STRETCH}; fk{id}++) {{"
                ));
                self.depth += 1;
                let head = self.loop_head(facts, r);
                let c = self.fast(r, cond)?;
                let c = self.named(c, &Ty::Bool);
                self.loop_tail(r, &head);
                self.emit_raw(format!("if (!{c}) {{ fdone{id} = true; break; }}"));
                self.fast_statement(r, body)?;
                self.loop_tail(r, &head);
                r.known = head;
                format!("if (fdone{id}) break;")
            }
            Loop::For {
                var, en, inclusive, ..
            } => {
                let end = if *inclusive {
                    format!("({en} + 1)")
                } else {
                    en.to_string()
                };
                self.emit_raw(format!(
                    "const int64_t fto{id} = (uint64_t){end} - (uint64_t)fat{id} > {STRETCH} ? fat{id} + {STRETCH} : {end};"
                ));
                self.emit_raw(format!(
                    "for (v{var} = fat{id}; v{var} < fto{id}; v{var}++) {{"
                ));
                self.depth += 1;
                let head = self.loop_head(facts, r);
                self.fast_statement(r, body)?;
                self.loop_tail(r, &head);
                r.known = head;
                format!("fat{id} = v{var};")
            }
        };
        if r.counts_nested {
            let step = match l {
                Loop::While(..) => String::new(),
                Loop::For { var, .. } => format!("v{var}++; "),
            };
            self.emit_raw(format!("if ({} < 0) {{ {step}break; }}", r.budget));
            let pad = "    ".repeat(self.depth - 1);
            self.body.insert_str(
                budget_at,
                &format!("{pad}int64_t {} = {NESTED};\n", r.budget),
            );
        }
        self.depth -= 1;
        self.emit_raw("}");
        for name in r.known.owed.keys().cloned().collect::<Vec<_>>() {
            self.check_name(r, &name);
        }
        for v in r.sticky.clone() {
            let (d, n) = self.hoisted[&v].clone();
            self.emit_raw(format!(
                "if (OL_UNLIKELY(!ol_slots_finite({d}, {n}))) goto {};",
                r.redo
            ));
        }
        self.emit_raw(ended);
        self.emit_raw("continue;");
        self.emit_raw(format!("{}:;", r.redo));
        for c in copies {
            self.emit_raw(c);
        }
        for (name, _) in scalars {
            self.emit_raw(format!("{name} = fwas{id}_{name};"));
        }
        if matches!(l, Loop::While(..)) {
            self.emit_raw(format!("fdone{id} = false;"));
        }
        self.emit_raw(format!("fback{id} = true;"));
        self.emit_raw("break;");
        self.depth -= 1;
        self.emit_raw("}");
        Some(())
    }

    /// What holds at the head of a loop each time round. A Float the body
    /// writes always from its own value is owed there; one it overwrites
    /// is checked now, before the loop can lose it.
    fn loop_head(&mut self, facts: &Facts, r: &mut Region) -> Known {
        for (p, keeps) in &facts.stores {
            let (name, ty) = self.place(*p);
            r.known.nonneg.remove(&name);
            if ty != Ty::Float {
                continue;
            }
            if *keeps {
                r.carried.insert(name.clone());
                r.known.owed.insert(name, 0);
            } else if r.known.owed.contains_key(&name) {
                self.check_name(r, &name);
            }
        }
        r.known.clone()
    }

    /// The end of a loop's body: what it owes beyond what its head
    /// expects is checked, since the next time round overwrites it.
    fn loop_tail(&mut self, r: &mut Region, head: &Known) {
        let extra: Vec<String> = r
            .known
            .owed
            .keys()
            .filter(|n| !head.owed.contains_key(*n))
            .cloned()
            .collect();
        for name in extra {
            self.check_name(r, &name);
        }
    }

    fn check_c(&mut self, r: &Region, c: &str) {
        self.emit_raw(format!(
            "if (OL_UNLIKELY(!(__builtin_fabs({c}) <= {FLOAT_MAX}))) goto {};",
            r.redo
        ));
    }

    fn check_name(&mut self, r: &mut Region, name: &str) {
        self.check_c(r, name);
        r.known.owed.remove(name);
    }

    fn fast_temp(&mut self, ty: &Ty, c: &str) -> String {
        self.tmp += 1;
        let name = format!("t{}", self.tmp);
        self.emit_raw(format!("{} {name} = {c};", cty(ty)));
        name
    }

    /// The value where something other than arithmetic keeping it
    /// non-finite uses it: checked when nothing else would remember it.
    fn settled(&mut self, r: &mut Region, v: Val) -> Val {
        if !v.fresh {
            return v;
        }
        let c = if is_trivial(&v.c) {
            v.c
        } else {
            self.fast_temp(&Ty::Float, &v.c)
        };
        self.check_c(r, &c);
        for k in &v.keeps {
            r.known.owed.remove(k);
        }
        Val {
            c,
            keeps: BTreeSet::new(),
            fresh: false,
            nonneg: v.nonneg,
        }
    }

    /// A compared value. One that would be checked by the end of the
    /// turn anyway is checked here instead, before the branch: a check
    /// after it keeps the C compiler from turning the branch into a
    /// conditional move.
    fn compared(&mut self, r: &mut Region, mut v: Val) -> Val {
        v.fresh |= v
            .keeps
            .iter()
            .any(|k| r.known.owed.contains_key(k) && !r.carried.contains(k));
        self.settled(r, v)
    }

    /// `name = v`, the value's debts passing to `name`.
    fn fast_store(&mut self, r: &mut Region, name: &str, depth: usize, v: Val) {
        if r.known.owed.contains_key(name) && !v.keeps.contains(name) {
            self.check_name(r, name);
        }
        self.emit_raw(format!("{name} = {};", v.c));
        let owes = v.fresh || v.keeps.iter().any(|k| r.known.owed.contains_key(k));
        for k in &v.keeps {
            r.known.owed.remove(k);
        }
        if owes {
            r.known.owed.insert(name.to_string(), depth);
        }
        if v.nonneg {
            r.known.nonneg.insert(name.to_string());
        } else {
            r.known.nonneg.remove(name);
        }
    }

    fn fast_statement(&mut self, r: &mut Region, e: &Expr) -> Option<()> {
        let outer = self.at_line(first_line(e));
        let written = self.fast_statement_here(r, e);
        self.line = outer;
        written
    }

    fn fast_statement_here(&mut self, r: &mut Region, e: &Expr) -> Option<()> {
        match &e.kind {
            K::Unit => Some(()),
            K::Block(items) => {
                for it in items {
                    self.fast_statement(r, it)?;
                }
                Some(())
            }
            K::Store(p, v) => {
                let (name, ty) = self.place(*p);
                if self.ty(v) != ty {
                    return None;
                }
                let x = self.fast(r, v)?;
                if ty == Ty::Float {
                    self.fast_store(r, &name, 0, x);
                } else {
                    self.emit_raw(format!("{name} = {};", x.c));
                }
                Some(())
            }
            K::ListSet {
                place: Place::Local(l),
                index,
                value,
                ..
            } => {
                if mutates(index) || mutates(value) {
                    return None;
                }
                let et = elem(&self.inst.vars[*l]);
                let vt = self.ty(value);
                if vt != et && !(et == Ty::Bit && vt == Ty::Int) {
                    return None;
                }
                let slot = match self.proven_slot(Place::Local(*l), index) {
                    Some(slot) => slot,
                    None => {
                        let i = self.fast(r, index)?;
                        let i = self.named(i, &Ty::Int);
                        let (d, n) = self.hoisted.get(l)?.clone();
                        self.emit_raw(format!(
                            "if (OL_UNLIKELY((uint64_t)({i}) >= (uint64_t){n})) goto {};",
                            r.redo
                        ));
                        format!("{d}[{i}]")
                    }
                };
                let mut x = self.fast(r, value)?;
                if et == Ty::Float {
                    if r.sticky.contains(l) {
                        for k in &x.keeps {
                            r.known.owed.remove(k);
                        }
                    } else {
                        x.fresh |= x.keeps.iter().any(|k| r.known.owed.contains_key(k));
                        x = self.settled(r, x);
                    }
                }
                let stored = if et == Ty::Bit {
                    format!("(uint8_t)({})", x.c)
                } else {
                    slot_make(&et, &x.c)
                };
                self.emit_raw(format!("{slot} = {stored};"));
                Some(())
            }
            K::If {
                cond, then, els, ..
            } => {
                let c = self.fast(r, cond)?;
                self.fast_branches(r, &c.c, then, els.as_deref(), None)
            }
            K::ForRange {
                var,
                start,
                end,
                inclusive,
                body,
            } => self.fast_for(r, *var, start, end, *inclusive, body),
            K::ListSet { .. }
            | K::While(..)
            | K::Loop(_)
            | K::ForList { .. }
            | K::ForMap { .. } => None,
            _ => {
                // An unused value: what it fails on still counts.
                let ty = self.ty(e);
                let x = self.fast(r, e)?;
                if ty == Ty::Float {
                    self.settled(r, x);
                }
                Some(())
            }
        }
    }

    fn fast_branches(
        &mut self,
        r: &mut Region,
        cond: &str,
        then: &Expr,
        els: Option<&Expr>,
        result: Option<(&str, &Ty)>,
    ) -> Option<()> {
        let before = r.known.clone();
        let outer = self.depth;
        self.emit_raw(format!("if ({cond}) {{"));
        self.fast_branch(r, then, result, outer)?;
        let after_then = std::mem::replace(&mut r.known, before);
        if let Some(x) = els {
            self.emit_raw("} else {");
            self.fast_branch(r, x, result, outer)?;
        }
        self.emit_raw("}");
        r.known.owed.extend(after_then.owed);
        r.known.nonneg.retain(|n| after_then.nonneg.contains(n));
        Some(())
    }

    fn fast_branch(
        &mut self,
        r: &mut Region,
        e: &Expr,
        result: Option<(&str, &Ty)>,
        outer: usize,
    ) -> Option<()> {
        self.depth += 1;
        match result {
            None => self.fast_statement(r, e)?,
            Some((name, ty)) => {
                if self.ty(e) != *ty {
                    return None;
                }
                let v = self.fast_valued(r, e)?;
                if *ty == Ty::Float {
                    self.fast_store(r, name, outer, v);
                } else {
                    self.emit_raw(format!("{name} = {};", v.c));
                }
            }
        }
        // A name declared in the branch ends with it.
        let ending: Vec<String> = r
            .known
            .owed
            .iter()
            .filter(|&(_, &d)| d > outer)
            .map(|(n, _)| n.clone())
            .collect();
        for name in ending {
            self.check_name(r, &name);
        }
        self.depth -= 1;
        Some(())
    }

    /// A block's value (its statements written first), or an expression's.
    fn fast_valued(&mut self, r: &mut Region, e: &Expr) -> Option<Val> {
        let K::Block(items) = &e.kind else {
            return self.fast(r, e);
        };
        let (last, init) = items.split_last()?;
        for it in init {
            self.fast_statement(r, it)?;
        }
        self.fast_valued(r, last)
    }

    fn fast_for(
        &mut self,
        r: &mut Region,
        var: VarId,
        start: &Expr,
        end: &Expr,
        inclusive: bool,
        body: &Expr,
    ) -> Option<()> {
        if mutates(start) || mutates(end) {
            return None;
        }
        let s = self.fast(r, start)?;
        let s = self.named(s, &Ty::Int);
        let en = self.fast(r, end)?;
        let en = if stores_read(body, end) {
            self.fast_temp(&Ty::Int, &en.c)
        } else {
            self.named(en, &Ty::Int)
        };
        let range = self.loop_range(start, end, inclusive);
        let mut tests = Vec::new();
        if inclusive && self.int_range(end).1 >= i64::MAX as i128 {
            tests.push(format!("{en} < INT64_MAX"));
        }
        self.ranges.insert(var, range);
        let proved = self.counted_shapes(var, body, &s, &en, inclusive);
        if !proved.is_empty() {
            if range.0 < 0 {
                tests.push(format!("{s} >= 0"));
            }
            tests.extend(proved.iter().map(|(_, t)| t.clone()));
        }
        let more = if inclusive { "<=" } else { "<" };
        if !tests.is_empty() {
            self.emit_raw(format!(
                "if (OL_UNLIKELY({s} {more} {en} && !({}))) goto {};",
                tests.join(" && "),
                r.redo
            ));
        }
        // A few turns of a nested loop need no counting: they are bounded
        // as the iterations around them are.
        if range.1 - range.0 >= 64 {
            r.counts_nested = true;
            self.emit_raw(format!(
                "if ({s} {more} {en} && OL_UNLIKELY(({b} -= ol_turns({s}, {en})) < -{NESTED_OVER})) goto {};",
                r.redo,
                b = r.budget,
            ));
        }
        for (shape, _) in &proved {
            self.proven.insert((*shape, var));
        }
        let mut facts = Facts::default();
        facts.gather(body);
        let head = self.loop_head(&facts, r);
        self.emit_raw(format!(
            "for (v{var} = {s}; v{var} {more} {en}; v{var}++) {{"
        ));
        self.depth += 1;
        self.fast_statement(r, body)?;
        self.loop_tail(r, &head);
        self.depth -= 1;
        self.emit_raw("}");
        // The loop may not have run, so its head's debts stand.
        r.known = head;
        for (shape, _) in &proved {
            self.proven.remove(&(*shape, var));
        }
        self.ranges.remove(&var);
        Some(())
    }

    fn named(&mut self, v: Val, ty: &Ty) -> String {
        if is_trivial(&v.c) {
            v.c
        } else {
            self.fast_temp(ty, &v.c)
        }
    }

    /// A list read by a region: its buffer and length in C.
    fn fast_list(&mut self, r: &Region, p: Place) -> Option<(String, String)> {
        if let Some(h) = self.hoisted_of(p) {
            return Some(h);
        }
        let (name, ty) = self.place(p);
        match &ty {
            Ty::List(_) => {}
            Ty::Opt(t) if matches!(**t, Ty::List(_)) => {
                self.emit_raw(format!("if (OL_UNLIKELY(!{name})) goto {};", r.redo));
            }
            _ => return None,
        }
        let data = if is_bytes(ty.base()) {
            format!("((const uint8_t *){name}->data)")
        } else {
            format!("{name}->data")
        };
        Some((data, format!("{name}->len")))
    }

    /// `o[index]`'s slot, bounds checked unless proved.
    fn fast_slot(&mut self, r: &mut Region, o: &Expr, index: &Expr) -> Option<String> {
        if let Some(slot) = self.proven_read(o, index) {
            return Some(slot);
        }
        let (d, n) = match &o.kind {
            K::Read(p) => self.fast_list(r, *p)?,
            K::Index(rows, inner) => {
                let Ty::List(row) = self.ty(rows).base().clone() else {
                    return None;
                };
                if !matches!(*row, Ty::List(_)) {
                    return None;
                }
                let row_slot = self.fast_slot(r, rows, inner)?;
                let row = self.fast_temp(&row, &format!("(ol_list *){row_slot}.p"));
                (
                    if is_bytes(&self.ty(o)) {
                        format!("((const uint8_t *){row}->data)")
                    } else {
                        format!("{row}->data")
                    },
                    format!("{row}->len"),
                )
            }
            _ => return None,
        };
        let i = self.fast(r, index)?;
        let i = self.named(i, &Ty::Int);
        self.emit_raw(format!(
            "if (OL_UNLIKELY((uint64_t)({i}) >= (uint64_t){n})) goto {};",
            r.redo
        ));
        Some(format!("{d}[{i}]"))
    }

    /// A scalar expression in a region, or None for anything a region does
    /// not do.
    fn fast(&mut self, r: &mut Region, e: &Expr) -> Option<Val> {
        if self.over.contains_key(&e.id) || self.inst.splits.contains_key(&e.id) {
            return None;
        }
        let ty = self.ty(e);
        if !matches!(ty, Ty::Int | Ty::Float | Ty::Bool) {
            return None;
        }
        match &e.kind {
            K::Int(_) | K::Bool(_) => Some(Val::plain(self.ex_raw(e).c)),
            K::Float(f) => Some(Val {
                nonneg: *f >= 0.0,
                ..Val::plain(float_lit(*f))
            }),
            K::Read(p) => {
                let (name, pt) = self.place(*p);
                if pt != ty {
                    return None;
                }
                let mut v = Val::plain(name.clone());
                if ty == Ty::Float {
                    v.nonneg = r.known.nonneg.contains(&name);
                    v.keeps.insert(name);
                }
                Some(v)
            }
            K::Check(v, ..) if self.ty(v) == ty => self.fast(r, v),
            K::Index(o, i) => {
                if mutates(o) || mutates(i) {
                    return None;
                }
                let bytes = is_bytes(self.ty(o).base());
                if bytes && matches!(self.ty(o), Ty::Opt(_)) {
                    return None;
                }
                let slot = self.fast_slot(r, o, i)?;
                let c = if bytes {
                    format!("((int64_t){slot})")
                } else {
                    slot_read(&ty, &slot)
                };
                Some(Val::plain(c))
            }
            K::If {
                cond,
                then,
                els: Some(els),
                valued: true,
            } => {
                let c = self.fast(r, cond)?;
                let t = self.fast_temp(&ty, zero(&ty));
                self.fast_branches(r, &c.c, then, Some(els), Some((&t, &ty)))?;
                let mut v = Val::plain(t.clone());
                if ty == Ty::Float {
                    v.keeps.insert(t);
                }
                Some(v)
            }
            K::And(a, b) | K::Or(a, b) => {
                let x = self.fast(r, a)?;
                let t = self.fast_temp(&Ty::Bool, &x.c);
                let test = if matches!(e.kind, K::And(..)) {
                    t.clone()
                } else {
                    format!("!{t}")
                };
                self.fast_branches(r, &test, b, None, Some((&t, &Ty::Bool)))?;
                Some(Val::plain(t))
            }
            K::Not(a) => {
                let x = self.fast(r, a)?;
                Some(Val::plain(format!("(!({}))", x.c)))
            }
            K::Neg(a) => {
                let x = self.fast(r, a)?;
                if ty == Ty::Int {
                    let x = self.named(x, &Ty::Int);
                    self.emit_raw(format!(
                        "if (OL_UNLIKELY({x} == INT64_MIN)) goto {};",
                        r.redo
                    ));
                    return Some(Val::plain(format!("(-({x}))")));
                }
                Some(Val {
                    c: format!("(-({}))", x.c),
                    nonneg: false,
                    ..x
                })
            }
            K::Bin(op, a, b) => self.fast_bin(r, *op, a, b, &ty),
            K::Builtin(b, args) => self.fast_builtin(r, *b, args, &ty),
            _ => None,
        }
    }

    fn fast_bin(&mut self, r: &mut Region, op: Op, a: &Expr, b: &Expr, ty: &Ty) -> Option<Val> {
        use Op::*;
        if mutates(a) || mutates(b) {
            return None;
        }
        let (at, bt) = (self.ty(a), self.ty(b));
        let x = self.fast(r, a)?;
        let mut y = self.fast(r, b)?;
        let sym = crate::infer::op_symbol(op);
        let float = |v: &str, t: &Ty| {
            if *t == Ty::Int {
                format!("((double)({v}))")
            } else {
                v.to_string()
            }
        };
        match (op, ty) {
            (Add | Sub | Mul | Div | Mod, Ty::Int) => {
                let (ra, rb) = (self.int_range(a), self.int_range(b));
                if matches!(op, Div | Mod) {
                    // The divisor is nearly always a literal.
                    let safe = constant_of(rb).is_some_and(|k| k != 0 && k != -1);
                    let (x, y) = (self.named(x, &Ty::Int), self.named(y, &Ty::Int));
                    if !safe {
                        self.emit_raw(format!(
                            "if (OL_UNLIKELY({y} == 0 || {y} == -1)) goto {};",
                            r.redo
                        ));
                    }
                    return Some(Val::plain(format!("({x} {sym} {y})")));
                }
                if fits_i64(range_op(op, ra, rb)) {
                    return Some(Val::plain(format!(
                        "((int64_t)((uint64_t)({}) {sym} (uint64_t)({})))",
                        x.c, y.c
                    )));
                }
                self.tmp += 1;
                let t = format!("t{}", self.tmp);
                let name = ["add", "sub", "mul"][op as usize];
                self.emit_raw(format!("int64_t {t};"));
                self.emit_raw(format!(
                    "if (OL_UNLIKELY(__builtin_{name}_overflow((int64_t)({}), (int64_t)({}), &{t}))) goto {};",
                    x.c, y.c, r.redo
                ));
                Some(Val::plain(t))
            }
            (Add | Sub | Mul | Div, Ty::Float) => {
                if op == Div {
                    // A finite number over an overflowed one is 0, so the
                    // divisor is remembered for itself; over zero it is
                    // not finite, which the result shows.
                    y = self.settled(r, y);
                }
                let mut keeps = x.keeps;
                let square = op == Mul && x.c == y.c && is_trivial(&x.c);
                let nonneg = square || (matches!(op, Add | Mul) && x.nonneg && y.nonneg);
                if op != Div {
                    keeps.extend(y.keeps);
                }
                Some(Val {
                    c: format!("({} {sym} {})", float(&x.c, &at), float(&y.c, &bt)),
                    keeps,
                    fresh: true,
                    nonneg,
                })
            }
            (Eq | Ne | Lt | Le | Gt | Ge, Ty::Bool)
                if at == bt && matches!(at, Ty::Int | Ty::Float | Ty::Bool) =>
            {
                let (x, y) = if at == Ty::Float {
                    (self.compared(r, x), self.compared(r, y))
                } else {
                    (x, y)
                };
                Some(Val::plain(format!("({} {sym} {})", x.c, y.c)))
            }
            _ => None,
        }
    }

    fn fast_builtin(&mut self, r: &mut Region, b: Builtin, args: &[Expr], ty: &Ty) -> Option<Val> {
        use Builtin::*;
        if args.iter().any(mutates) {
            return None;
        }
        if b == Len {
            let K::Read(p) = args[0].kind else {
                return None;
            };
            return Some(Val::plain(self.fast_list(r, p)?.1));
        }
        let t = self.ty(args.first()?);
        if !matches!(t, Ty::Int | Ty::Float) {
            return None;
        }
        match b {
            ToFloat if t == Ty::Int => {
                let x = self.fast(r, &args[0])?;
                Some(Val::plain(format!("((double)({}))", x.c)))
            }
            ToFloat => self.fast(r, &args[0]),
            ToInt if t == Ty::Int => self.fast(r, &args[0]),
            ToInt | Round | Floor | Ceil | Trunc if t == Ty::Float => {
                let x = self.fast(r, &args[0])?;
                let f = match b {
                    Round => "round",
                    Floor => "floor",
                    Ceil => "ceil",
                    _ => "trunc",
                };
                // Out of Int's range, a non-finite value included, goes
                // back; so the conversion also checks what it converts.
                let w = self.fast_temp(&Ty::Float, &format!("{f}({})", x.c));
                self.emit_raw(format!(
                    "if (OL_UNLIKELY(!({w} >= -9223372036854775808.0 && {w} < 9223372036854775808.0))) goto {};",
                    r.redo
                ));
                for k in &x.keeps {
                    r.known.owed.remove(k);
                }
                Some(Val::plain(format!("((int64_t){w})")))
            }
            Abs if t == Ty::Float => {
                let x = self.fast(r, &args[0])?;
                Some(Val {
                    c: format!("fabs({})", x.c),
                    nonneg: true,
                    ..x
                })
            }
            Sqrt => {
                let x = self.fast(r, &args[0])?;
                if t == Ty::Int {
                    return None;
                }
                let c = if x.nonneg {
                    x.c.clone()
                } else {
                    let c = if is_trivial(&x.c) {
                        x.c.clone()
                    } else {
                        self.fast_temp(&Ty::Float, &x.c)
                    };
                    self.emit_raw(format!("if (OL_UNLIKELY({c} < 0.0)) goto {};", r.redo));
                    c
                };
                Some(Val {
                    c: format!("sqrt({c})"),
                    nonneg: true,
                    ..x
                })
            }
            Sin | Cos if t == Ty::Float => {
                let x = self.fast(r, &args[0])?;
                let x = self.settled(r, x);
                let f = if b == Sin { "sin" } else { "cos" };
                Some(Val::plain(format!("{f}({})", x.c)))
            }
            Min | Max if self.ty(&args[1]) == t && *ty == t => {
                let (x, y) = (self.fast(r, &args[0])?, self.fast(r, &args[1])?);
                let (x, y) = if t == Ty::Float {
                    (self.settled(r, x), self.settled(r, y))
                } else {
                    (x, y)
                };
                let (x, y) = (self.named(x, &t), self.named(y, &t));
                let cmp = if b == Min { "<" } else { ">" };
                Some(Val::plain(format!("(({x}) {cmp} ({y}) ? ({x}) : ({y}))")))
            }
            _ => None,
        }
    }
}

/// What a loop's body does that decides how a region treats it.
#[derive(Default)]
struct Facts {
    /// Each scalar stored, and whether every store keeps it non-finite
    /// once it is.
    stores: std::collections::BTreeMap<Place, bool>,
    list_writes: std::collections::BTreeMap<VarId, bool>,
    list_reads: BTreeSet<VarId>,
    nested: bool,
}

impl Facts {
    fn gather(&mut self, e: &Expr) {
        match &e.kind {
            K::Store(p, v) => {
                let keeps = keeps_overflow(v, &|x| matches!(x.kind, K::Read(q) if q == *p));
                *self.stores.entry(*p).or_insert(true) &= keeps;
            }
            K::ListSet {
                place: Place::Local(l),
                index,
                value,
                ..
            } => {
                let keeps = keeps_overflow(value, &|x| match &x.kind {
                    K::Index(o, i) => {
                        matches!(o.kind, K::Read(Place::Local(q)) if q == *l)
                            && same_index(i, index)
                    }
                    _ => false,
                });
                *self.list_writes.entry(*l).or_insert(true) &= keeps;
            }
            K::ForRange { .. } => self.nested = true,
            K::Index(o, _) => {
                if let K::Read(Place::Local(l)) = o.kind {
                    self.list_reads.insert(l);
                }
            }
            _ => {}
        }
        for c in children(e) {
            self.gather(c);
        }
    }
}

/// Whether `e` is non-finite whenever the part of it `is` picks is.
fn keeps_overflow(e: &Expr, is: &dyn Fn(&Expr) -> bool) -> bool {
    is(e)
        || match &e.kind {
            K::Bin(Op::Add | Op::Sub | Op::Mul, a, b) => {
                keeps_overflow(a, is) || keeps_overflow(b, is)
            }
            K::Bin(Op::Div, a, _) | K::Neg(a) | K::Check(a, ..) => keeps_overflow(a, is),
            K::Builtin(Builtin::Abs | Builtin::Sqrt | Builtin::ToFloat, args) => {
                keeps_overflow(&args[0], is)
            }
            _ => false,
        }
}

/// Two index expressions, evaluated with nothing written between, that
/// are the same number.
fn same_index(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (K::Int(x), K::Int(y)) => x == y,
        (K::Read(p), K::Read(q)) => p == q,
        (K::Bin(o, a1, a2), K::Bin(q, b1, b2)) => {
            o == q && same_index(a1, b1) && same_index(a2, b2)
        }
        _ => false,
    }
}

fn mutates(e: &Expr) -> bool {
    matches!(e.kind, K::Store(..) | K::ListSet { .. }) || children(e).into_iter().any(mutates)
}

fn count_stores(e: &Expr, out: &mut HashMap<Place, usize>) {
    if let K::Store(p, _) = e.kind {
        *out.entry(p).or_insert(0) += 1;
    }
    for c in children(e) {
        count_stores(c, out);
    }
}
