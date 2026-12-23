//! What one module's generator may know of the rest of the program, and a
//! record of what it asked.
//!
//! The C of a module is kept between builds (kept.rs), and is good again
//! only while everything it was made from is the same. Its own file is
//! known; what it read of other modules is whatever the generator asked
//! for. So the generator has no way to the loader or to `Shared`: it holds
//! a `View`, and each method of it is a question, defined once below.
//! Asking one looks the answer up and notes the question with a digest of
//! the answer. `still_holds` looks the same questions up again, with the
//! same code, in a later build's program.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Debug;

use olang::ast::{self, Statement, TypeAnnotation, TypeDecl, UseItem};

use super::{
    Effect, FnId, FnInfo, GlobalId, Import, ModId, Name, Shared, VariantId, VariantInfo, fn_hands,
};
use crate::digest::Digest;

/// A function as its callers see it.
#[derive(Clone, Debug)]
pub(super) struct Signature {
    pub(super) name: String,
    pub(super) module: ModId,
    /// Each parameter's name, and whether it has a default.
    pub(super) parameters: Vec<(String, bool)>,
    /// The parameters it owns.
    pub(super) owned: Vec<bool>,
    /// Whether it takes its first argument when the runtime hands it over.
    pub(super) hands: bool,
}

/// Part of a question, as a kept file holds it.
pub(super) trait Stored: Sized {
    fn put(&self, to: &mut Vec<u8>);
    /// None when the bytes are not what `put` wrote.
    fn take(from: &mut &[u8]) -> Option<Self>;
}

impl Stored for usize {
    fn put(&self, to: &mut Vec<u8>) {
        to.extend((*self as u64).to_le_bytes());
    }
    fn take(from: &mut &[u8]) -> Option<usize> {
        let (number, rest) = from.split_first_chunk::<8>()?;
        *from = rest;
        usize::try_from(u64::from_le_bytes(*number)).ok()
    }
}

impl Stored for u32 {
    fn put(&self, to: &mut Vec<u8>) {
        (*self as usize).put(to);
    }
    fn take(from: &mut &[u8]) -> Option<u32> {
        u32::try_from(usize::take(from)?).ok()
    }
}

impl Stored for bool {
    fn put(&self, to: &mut Vec<u8>) {
        to.push(*self as u8);
    }
    fn take(from: &mut &[u8]) -> Option<bool> {
        let (byte, rest) = from.split_first()?;
        *from = rest;
        (*byte < 2).then_some(*byte == 1)
    }
}

impl Stored for String {
    fn put(&self, to: &mut Vec<u8>) {
        self.len().put(to);
        to.extend(self.as_bytes());
    }
    fn take(from: &mut &[u8]) -> Option<String> {
        let len = usize::take(from)?;
        let (text, rest) = from.split_at_checked(len)?;
        *from = rest;
        String::from_utf8(text.to_vec()).ok()
    }
}

impl<T: Stored> Stored for Vec<T> {
    fn put(&self, to: &mut Vec<u8>) {
        self.len().put(to);
        self.iter().for_each(|x| x.put(to));
    }
    fn take(from: &mut &[u8]) -> Option<Vec<T>> {
        (0..usize::take(from)?).map(|_| T::take(from)).collect()
    }
}

impl<A: Stored, B: Stored> Stored for (A, B) {
    fn put(&self, to: &mut Vec<u8>) {
        self.0.put(to);
        self.1.put(to);
    }
    fn take(from: &mut &[u8]) -> Option<(A, B)> {
        Some((A::take(from)?, B::take(from)?))
    }
}

impl<A: Stored, B: Stored, C: Stored> Stored for (A, B, C) {
    fn put(&self, to: &mut Vec<u8>) {
        self.0.put(to);
        self.1.put(to);
        self.2.put(to);
    }
    fn take(from: &mut &[u8]) -> Option<(A, B, C)> {
        Some((A::take(from)?, B::take(from)?, C::take(from)?))
    }
}

impl<T: Stored> Stored for Option<T> {
    fn put(&self, to: &mut Vec<u8>) {
        self.is_some().put(to);
        if let Some(x) = self {
            x.put(to);
        }
    }
    fn take(from: &mut &[u8]) -> Option<Option<T>> {
        Some(if bool::take(from)? {
            Some(T::take(from)?)
        } else {
            None
        })
    }
}

/// A `use`'s path and items: what finds it in the loader's tables.
impl Stored for UseItem {
    fn put(&self, to: &mut Vec<u8>) {
        serde_json::to_string(self)
            .expect("an item serializes")
            .put(to);
    }
    fn take(from: &mut &[u8]) -> Option<UseItem> {
        serde_json::from_str(&String::take(from)?).ok()
    }
}

/// Each question: its name, what it is asked with, and how its answer is
/// looked up. The macro makes of it the `View` method that asks it, and
/// the `Question` that is kept and looked up again; both run the one
/// expression here.
macro_rules! questions {
    ($($(#[$doc:meta])* $name:ident($($arg:ident: $kind:ty),*) -> $answer:ty = |$program:ident| $look:expr;)*) => {
        #[allow(non_camel_case_types)]
        #[derive(Clone, PartialEq, Eq, Hash, Debug)]
        enum Question {
            $($name($($kind),*),)*
        }

        impl Question {
            fn answer(&self, program: &Shared) -> Digest {
                match self {
                    $(Question::$name($($arg),*) => Digest::of(&look::$name(program, $($arg),*)),)*
                }
            }
        }

        impl Stored for Question {
            fn put(&self, to: &mut Vec<u8>) {
                match self {
                    $(Question::$name($($arg),*) => {
                        stringify!($name).to_string().put(to);
                        $($arg.put(to);)*
                    })*
                }
            }
            fn take(from: &mut &[u8]) -> Option<Question> {
                match String::take(from)?.as_str() {
                    $(stringify!($name) => Some(Question::$name($(<$kind>::take(from)?),*)),)*
                    _ => None,
                }
            }
        }

        /// The answers, unrecorded.
        mod look {
            use super::*;
            $(#[allow(clippy::ptr_arg)] // the questions' own key types
            pub(super) fn $name($program: &Shared, $($arg: &$kind),*) -> $answer { $look })*
        }

        impl View<'_> {
            $($(#[$doc])* pub(super) fn $name(&self, $($arg: $kind),*) -> $answer {
                let answer = look::$name(self.program, $(&$arg),*);
                self.note(Question::$name($($arg),*), &answer);
                answer
            })*
        }
    };
}

questions! {
    /// The ids of the module's own functions, in order.
    own_functions(m: ModId) -> Vec<FnId> = |p| p.functions[*m].clone();
    /// The file as errors name it.
    display(m: ModId) -> String = |p| p.ld.mods[*m].display.clone();
    path(m: ModId) -> std::path::PathBuf = |p| p.ld.mods[*m].path.clone();
    /// What a name is at a module's top level.
    in_scope(m: ModId, name: String) -> Option<Name> = |p| p.ld.mods[*m].scope.get(name).cloned();
    scope_names(m: ModId) -> Vec<String> = |p| sorted(p.ld.mods[*m].scope.keys().cloned());
    /// What a module gives an importer of `name`.
    export(m: ModId, name: String) -> Option<Name> = |p| p.ld.mods[*m].exports.get(name).cloned();
    exports(m: ModId) -> Vec<(String, Name)> = |p| {
        let mut all: Vec<(String, Name)> =
            p.ld.mods[*m].exports.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    };
    /// The names of the run's module value.
    shares(m: ModId) -> Vec<String> = |p| p.ld.mods[*m].shares.clone();
    has_export(m: ModId, name: String) -> bool = |p| p.ld.mods[*m].has_export(name);
    has_macro(m: ModId, name: String) -> bool = |p| p.ld.mods[*m].macros.iter().any(|have| have == name);
    in_prelude(name: String) -> bool = |p| p.ld.prelude().contains(name);
    prelude_names() -> Vec<String> = |p| sorted(p.ld.prelude().iter().cloned());
    bound_above(m: ModId, line: u32) -> Vec<String> = |p| p.ld.bound_above(*m, *line);
    signature(f: FnId) -> Signature = |p| {
        let decl = &p.ld.funcs[*f].decl;
        let owned = p.owned_params(*f).to_vec();
        Signature {
            name: decl.name.clone(),
            module: p.ld.funcs[*f].module,
            parameters: decl.parameters.iter().map(|x| (x.name.clone(), x.default_value.is_some())).collect(),
            hands: fn_hands(decl, &owned),
            owned,
        }
    };
    /// The line a function is declared at.
    function_line(f: FnId) -> u32 = |p| p.ld.funcs[*f].line;
    /// The typed entries of a function.
    island(m: ModId, name: String) -> Option<Vec<crate::island::Entry>> =
        |p| p.islands.get(&(*m, name.clone())).cloned();
    /// Whether the program has a trait's or an impl's method of the name.
    is_trait_method(name: String) -> bool = |p| p.trait_methods.contains(name);
    has_aliases() -> bool = |p| !p.aliases.is_empty();
    /// What a module means by the name of a type alias, wherever the
    /// program declares it.
    alias(m: ModId, name: String) -> Option<TypeAnnotation> =
        |p| p.aliases_in.get(m).unwrap_or(&p.aliases).get(name).cloned();
    /// The declaration a module means by a type's name, and its module.
    type_named(m: ModId, name: String) -> Option<(ModId, TypeDecl)> =
        |p| p.ld.type_named(*m, name, true, 0).map(|(from, t)| (from, t.clone()));
    /// Whether the program declares several structs of the name.
    is_shared_type_name(name: String) -> bool = |p| p.shared_type_names.contains(name);
    variant(id: VariantId) -> VariantInfo = |p| p.ld.variants[*id].clone();
    /// Where a variant is kept, if another one has its name.
    variant_global(id: VariantId) -> Option<GlobalId> = |p| p.variant_globals.get(id).copied();
    /// The same for the first variant of a name in a module's enum.
    declared_variant_global(m: ModId, type_name: String, name: String) -> Option<GlobalId> = |p| {
        let declared = |v: &VariantInfo| v.module == *m && v.type_name == *type_name && v.name == *name;
        p.ld.variants.iter().position(declared).and_then(|id| p.variant_globals.get(&id).copied())
    };
    is_olang_module(name: String) -> bool = |p| p.ld.is_olang_module(name);
    module_name_is_free(name: String) -> bool = |p| p.ld.module_name_is_free(name);
    olang_module(path: Vec<String>) -> Option<String> = |p| p.ld.olang_module(path).map(String::from);
    /// The module a `use` of the module's loaded.
    use_target(m: ModId, path: Vec<String>) -> Option<ModId> = |p| p.ld.uses.get(&(*m, path.clone())).copied();
    effect(m: ModId, statement: usize) -> Effect =
        |p| p.ld.effects.get(&(*m, *statement)).cloned().unwrap_or_default();
    nested_use(m: ModId, path: Vec<String>, items: Vec<UseItem>) -> Vec<Import> =
        |p| p.ld.nested_uses.get(&(*m, path.clone(), items.clone())).cloned().unwrap_or_default();
    use_error(m: ModId, path: Vec<String>, items: Vec<UseItem>) -> Option<String> =
        |p| p.ld.nested_errors.get(&(*m, path.clone(), items.clone())).cloned();
    /// Whether a name of the module is bound more than once, in this global.
    is_rebound(m: ModId, name: String, global: GlobalId) -> bool =
        |p| p.ld.rebound.get(&(*m, name.clone())).is_some_and(|r| r.global == *global);
    /// The globals the module binds before its first statement: the names it
    /// binds more than once, with the function each is until then, and those
    /// that are olang's until then.
    bound_on_entry(m: ModId) -> Vec<(GlobalId, String, Option<FnId>)> = |p| {
        let mut all: Vec<(GlobalId, String, Option<FnId>)> = p.ld.rebound.iter()
            .filter(|((module, _), _)| module == m)
            .map(|((_, name), rebound)| (rebound.global, name.clone(), rebound.function))
            .collect();
        for (module, global, name) in &p.ld.olang_first {
            if module == m && !all.iter().any(|(known, ..)| known == global) {
                all.push((*global, name.clone(), None));
            }
        }
        all.sort();
        all
    };
    /// Where a name that may be read before it is bound is bound.
    read_early(m: ModId, name: String) -> Option<usize> = |p| p.ld.read_early.get(&(*m, name.clone())).copied();
    /// The first statement that may run a function before its file's last
    /// binding, and one that may run the methods declared at a statement.
    function_runs(m: ModId, name: String) -> Option<usize> =
        |p| p.ld.function_runs.get(&(*m, name.clone())).copied();
    methods_run(m: ModId, statement: usize) -> Option<usize> =
        |p| p.ld.methods_run.get(&(*m, *statement)).copied();
}

fn sorted(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut names: Vec<String> = names.collect();
    names.sort();
    names
}

/// The questions one module's generator asked, and their answers' digests.
#[derive(Default)]
pub(super) struct Asked {
    seen: HashSet<Question>,
    inorder: Vec<(Question, Digest)>,
}

impl Asked {
    /// Whether `program` answers each question as it was answered then.
    /// In the order they were asked: an answer may hold a number (a
    /// module, a function) the next question uses, so a question is only
    /// looked up once those before it are known to be the same.
    pub(super) fn still_holds(&self, program: &Shared) -> bool {
        self.inorder
            .iter()
            .all(|(question, digest)| question.answer(program) == *digest)
    }

    pub(super) fn put(&self, to: &mut Vec<u8>) {
        self.inorder.len().put(to);
        for (question, digest) in &self.inorder {
            question.put(to);
            to.extend(digest.bytes());
        }
    }

    pub(super) fn take(from: &mut &[u8]) -> Option<Asked> {
        let mut inorder = Vec::new();
        for _ in 0..usize::take(from)? {
            let question = Question::take(from)?;
            let (digest, rest) = from.split_first_chunk::<16>()?;
            *from = rest;
            inorder.push((question, Digest::from_bytes(*digest)));
        }
        Some(Asked {
            seen: HashSet::new(),
            inorder,
        })
    }
}

/// How deep aliases of aliases go, as in the interpreter's checks.
const ALIAS_DEPTH: usize = 16;

/// The program as one module's generator sees it.
pub(super) struct View<'a> {
    program: &'a Shared<'a>,
    /// The module whose own file the generator may read unrecorded: it is
    /// part of what the kept C is found by. None: every module's (the one
    /// generator of a whole program, whose C is not kept).
    own: Option<ModId>,
    asked: RefCell<Asked>,
}

impl<'a> View<'a> {
    pub(super) fn new(program: &'a Shared<'a>, own: Option<ModId>) -> View<'a> {
        View {
            program,
            own,
            asked: RefCell::default(),
        }
    }

    pub(super) fn asked(self) -> Asked {
        self.asked.into_inner()
    }

    fn note(&self, question: Question, answer: &impl Debug) {
        let mut asked = self.asked.borrow_mut();
        if self.own.is_some() && !asked.seen.contains(&question) {
            asked.seen.insert(question.clone());
            asked.inorder.push((question, Digest::of(answer)));
        }
    }

    /// Whether the C gets olang's lines and names. The same for a whole
    /// build, and in what the kept C is found by.
    pub(super) fn lines(&self) -> bool {
        self.program.lines
    }

    fn assert_own(&self, m: ModId) {
        assert!(
            self.own.is_none_or(|own| own == m),
            "a module's generator read another's file"
        );
    }

    /// The statements of the module's own file.
    pub(super) fn statements(&self, m: ModId) -> &'a [Statement] {
        self.assert_own(m);
        &self.program.ld.mods[m].statements
    }

    /// A function of the module's own file.
    pub(super) fn own_function(&self, f: FnId) -> &'a FnInfo {
        let info = &self.program.ld.funcs[f];
        self.assert_own(info.module);
        info
    }

    /// An annotation of module `m` with the aliases replaced by what they
    /// name there.
    pub(super) fn resolve_aliases(&self, annotation: &TypeAnnotation, m: ModId) -> TypeAnnotation {
        if !self.has_aliases() {
            return annotation.clone();
        }
        // the aliases it names, those they name and so on: the only ones
        // that can have a part in it
        let mut aliases = HashMap::new();
        let mut names = crate::walk::names(annotation);
        let mut looked_for: HashSet<String> = names.iter().cloned().collect();
        while let Some(name) = names.pop() {
            if let Some(alias) = self.alias(m, name.clone()) {
                names.extend(
                    crate::walk::names(&alias)
                        .into_iter()
                        .filter(|n| looked_for.insert(n.clone())),
                );
                aliases.insert(name, alias);
            }
        }
        ast::resolve_type_aliases(annotation, &aliases, ALIAS_DEPTH)
    }
}
