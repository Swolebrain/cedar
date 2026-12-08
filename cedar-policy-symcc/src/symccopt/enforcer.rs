/*
 * Copyright Cedar Contributors
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      https://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! This module is as straightforward a translation as possible of
//! <https://github.com/cedar-policy/cedar-spec/blob/main/cedar-lean/Cedar/SymCCOpt/Enforcer.lean>.

use std::collections::BTreeSet;

use itertools::Itertools;

use crate::symcc::{self, factory::some_of, term::Term};

use super::{CompiledPolicy, CompiledPolicySet};

pub fn enforce_compiled_policy(cp: &CompiledPolicy) -> BTreeSet<Term> {
    let tr = cp
        .footprint
        .iter()
        .cartesian_product(&cp.footprint)
        .map(|(term1, term2)| symcc::enforcer::transitivity(term1, term2, &cp.symenv.entities));
    cp.acyclicity.iter().cloned().chain(tr).collect()
}

#[expect(dead_code, reason = "exists in the Lean")]
pub fn enforce_compiled_policyset(cpset: &CompiledPolicySet) -> BTreeSet<Term> {
    let tr = cpset
        .footprint
        .iter()
        .cartesian_product(&cpset.footprint)
        .map(|(term1, term2)| symcc::enforcer::transitivity(term1, term2, &cpset.symenv.entities));
    cpset.acyclicity.iter().cloned().chain(tr).collect()
}

pub fn enforce_pair_compiled_policy(cp1: &CompiledPolicy, cp2: &CompiledPolicy) -> BTreeSet<Term> {
    assert_eq!(&cp1.symenv, &cp2.symenv);
    let footprint: Vec<_> = cp1.footprint.union(&cp2.footprint).collect();
    let tr = footprint
        .iter()
        .cartesian_product(&footprint)
        .map(|(term1, term2)| symcc::enforcer::transitivity(term1, term2, &cp1.symenv.entities));
    cp1.acyclicity
        .union(&cp2.acyclicity)
        .cloned()
        .chain(tr)
        .collect()
}

pub fn enforce_pair_compiled_policyset(
    cpset1: &CompiledPolicySet,
    cpset2: &CompiledPolicySet,
) -> BTreeSet<Term> {
    assert_eq!(&cpset1.symenv, &cpset2.symenv);
    let footprint: Vec<_> = cpset1.footprint.union(&cpset2.footprint).collect();
    let tr = footprint
        .iter()
        .cartesian_product(&footprint)
        .map(|(term1, term2)| symcc::enforcer::transitivity(term1, term2, &cpset1.symenv.entities));
    cpset1
        .acyclicity
        .union(&cpset2.acyclicity)
        .cloned()
        .chain(tr)
        .collect()
}

/// Like `enforce_compiled_policyset()`, but with the `extra` terms added to
/// the footprint: each gets an acyclicity constraint, and takes part in the
/// transitivity constraints like any other footprint term. With no `extra`
/// terms, this is exactly `enforce_compiled_policyset()`.
///
/// Footprint terms have type `TermType::Option(TermType::Entity)`, so an
/// `extra` term of entity type is wrapped in `some` first (making it equal to
/// the footprint term the compiler would produce for it). Terms of any other
/// type generate only trivial (`true`) constraints and are dropped.
///
/// Both constraints hold for every term in every well-formed entity store (a
/// Cedar hierarchy is the irreflexive transitive closure of a DAG), so
/// asserting them over more terms is sound: it only rules out models that no
/// real store allows.
///
/// This function has no analogue in the Lean (as of this writing).
pub fn enforce_compiled_policyset_with_footprint(
    cpset: &CompiledPolicySet,
    extra: impl IntoIterator<Item = Term>,
) -> BTreeSet<Term> {
    let entities = &cpset.symenv.entities;
    let extra: BTreeSet<Term> = extra
        .into_iter()
        .filter_map(|t| {
            let ty = t.type_of();
            if ty.is_option_entity_type() {
                Some(t)
            } else if ty.is_entity_type() {
                Some(some_of(t))
            } else {
                None
            }
        })
        .collect();
    let footprint: BTreeSet<&Term> = cpset.footprint.iter().chain(&extra).collect();
    let tr = footprint
        .iter()
        .cartesian_product(&footprint)
        .map(|(term1, term2)| symcc::enforcer::transitivity(term1, term2, entities));
    let ac = extra
        .iter()
        .map(|t| symcc::enforcer::acyclicity(t, entities));
    cpset
        .acyclicity
        .iter()
        .cloned()
        .chain(ac)
        .chain(tr)
        .collect()
}

#[cfg(test)]
mod test {
    use cedar_policy::{RequestEnv, Schema};
    use cedar_policy_core::{ast::PolicySet, parser::parse_policyset};

    use super::{enforce_compiled_policyset_with_footprint, enforce_pair_compiled_policyset};
    use crate::symcc::factory::some_of;
    use crate::symcc::term::Term;
    use crate::symcc::CompiledSchema;
    use crate::symccopt::CompiledPolicySet;

    /// With no extra terms, the result is the single-policyset enforcement
    /// that `verify_always_allows_opt()` uses (via the pair enforcer).
    #[test]
    fn enforce_compiled_policyset_without_extra_matches_pair_enforcer() {
        let schema = Schema::from_cedarschema_str(
            r#"
            entity Org;
            entity Group in [Org];
            entity User in [Group];
            entity Doc in [Group] { owner: User };
            action view appliesTo { principal: User, resource: Doc };
            "#,
        )
        .unwrap()
        .0;
        let env = RequestEnv::new(
            "User".parse().unwrap(),
            r#"Action::"view""#.parse().unwrap(),
            "Doc".parse().unwrap(),
        );
        let compiled_schema = CompiledSchema::new(&schema).unwrap();
        let compile = |src: &str| {
            let pset: PolicySet = parse_policyset(src).unwrap();
            CompiledPolicySet::compile(&pset, &env, &compiled_schema).unwrap()
        };
        for src in [
            r#"permit(principal in Group::"a", action, resource);"#,
            r#"permit(principal, action, resource) when { resource.owner in Org::"o" };
               permit(principal in Group::"a", action, resource in Group::"b");"#,
        ] {
            let cpset = compile(src);
            assert_eq!(
                enforce_compiled_policyset_with_footprint(&cpset, []),
                enforce_pair_compiled_policyset(&cpset, &cpset),
                "disagreement for:\n{src}"
            );
        }
    }

    #[test]
    fn enforce_compiled_policyset_with_extra_footprint() {
        let schema = Schema::from_cedarschema_str(
            r#"
            entity Group;
            entity User in [Group, User];
            entity Doc { owner: User };
            action view appliesTo { principal: User, resource: Doc };
            "#,
        )
        .unwrap()
        .0;
        let env = RequestEnv::new(
            "User".parse().unwrap(),
            r#"Action::"view""#.parse().unwrap(),
            "Doc".parse().unwrap(),
        );
        let compiled_schema = CompiledSchema::new(&schema).unwrap();
        let compile = |src: &str| {
            let pset: PolicySet = parse_policyset(src).unwrap();
            CompiledPolicySet::compile(&pset, &env, &compiled_schema).unwrap()
        };
        let principal = compiled_schema.sym_env(&env).unwrap().request.principal;
        let enforce = |cpset: &CompiledPolicySet, extra: Vec<Term>| {
            enforce_compiled_policyset_with_footprint(cpset, extra)
        };

        // `principal` is only on the right of `in`, so it is not in the
        // footprint, and passing it adds constraints.
        let rhs =
            compile("permit(principal, action, resource) when { resource.owner in principal };");
        let plain = enforce(&rhs, vec![]);
        let with_p = enforce(&rhs, vec![principal.clone()]);
        assert!(with_p.is_superset(&plain));
        assert_ne!(with_p, plain);
        // An entity-typed term is wrapped in `some`, matching the footprint form.
        assert_eq!(with_p, enforce(&rhs, vec![some_of(principal.clone())]));
        // Non-entity terms are ignored.
        assert_eq!(plain, enforce(&rhs, vec![Term::from(true)]));

        // `principal` on the left of `in` is already in the footprint, so
        // passing it again changes nothing.
        let lhs =
            compile("permit(principal, action, resource) when { principal in resource.owner };");
        assert_eq!(enforce(&lhs, vec![]), enforce(&lhs, vec![principal]));
    }
}
