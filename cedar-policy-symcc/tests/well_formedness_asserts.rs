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

#![expect(clippy::unwrap_used, reason = "unit test code")]

//! Tests for the experimental `CompiledPolicySet::term()`,
//! `CompiledPolicySet::symenv()`, and `well_formedness_asserts_with_footprint()`
//! APIs.

use std::collections::BTreeSet;
use std::sync::Arc;

use cedar_policy::{EntityUid, PolicySet, RequestEnv, Schema};
use cedar_policy_symcc::{
    always_allows_asserts, implies_asserts, solver::LocalSolver, term::Term, term_factory,
    term_type::TermType, well_formedness_asserts_with_footprint, CedarSymCompiler,
    CompiledPolicySet, CompiledSchema, SymEnv,
};

mod utils;

const SCHEMA: &str = r#"
    entity Org;
    entity Group in [Org];
    entity User in [User, Group] { age: Long };
    entity Doc { owner: User, group: Group };
    action view appliesTo { principal: User, resource: Doc };
"#;

fn req_env() -> RequestEnv {
    utils::req_env_from_strs("User", r#"Action::"view""#, "Doc")
}

fn pset(src: &str) -> PolicySet {
    src.parse().unwrap()
}

fn compile(src: &str, schema: &Schema, symenv: SymEnv) -> CompiledPolicySet {
    CompiledPolicySet::compile_with_custom_symenv(&pset(src), &req_env(), schema, symenv).unwrap()
}

fn as_set(asserts: &[Term]) -> BTreeSet<Term> {
    asserts.iter().cloned().collect()
}

#[test]
fn term_and_symenv_accessors() {
    let schema = utils::schema_from_cedarstr(SCHEMA);
    let compiled_schema = CompiledSchema::new(&schema).unwrap();
    let base = compiled_schema.sym_env(&req_env()).unwrap();
    let c1 = compile(
        r#"permit(principal in Group::"a", action, resource);"#,
        &schema,
        base.clone(),
    );
    let c2 = compile(
        "permit(principal, action, resource) when { principal.age > 18 };",
        &schema,
        base.clone(),
    );
    assert_eq!(c1.symenv(), &base);
    assert_eq!(c2.symenv(), &base);
    // `implies_asserts` ends with the negated query over the two compiled terms
    let asserts = implies_asserts(&c1, &c2);
    assert_eq!(
        asserts.asserts().last(),
        Some(&term_factory::not(term_factory::implies(
            c1.term().clone(),
            c2.term().clone()
        )))
    );
    // `compile()` also exposes the default symenv
    let c3 = CompiledPolicySet::compile(
        &pset("permit(principal, action, resource);"),
        &req_env(),
        &compiled_schema,
    )
    .unwrap();
    assert_eq!(c3.symenv(), &base);
    assert_eq!(c3.term(), &Term::from(true));
}

/// Returns the well-formedness asserts of `c` with no extra footprint terms.
fn wf(c: &CompiledPolicySet) -> BTreeSet<Term> {
    as_set(&well_formedness_asserts_with_footprint(c, []))
}

#[test]
fn wf_asserts_without_extra_match_always_allows() {
    let schema = utils::schema_from_cedarstr(SCHEMA);
    let base = SymEnv::new(&schema, &req_env()).unwrap();
    let c = compile(
        r#"permit(principal, action, resource) when {
            principal in resource.group && resource.group in Org::"o"
        };"#,
        &schema,
        base,
    );
    // `always_allows_asserts()` is the well-formedness assumptions followed
    // by the negated query.
    let always = always_allows_asserts(&c);
    let (query, assumptions) = always.asserts().split_last().unwrap();
    assert_eq!(query, &term_factory::not(c.term().clone()));
    assert!(!wf(&c).is_empty());
    assert_eq!(wf(&c), as_set(assumptions));
    // Non-entity extra terms are ignored.
    assert_eq!(
        wf(&c),
        as_set(&well_formedness_asserts_with_footprint(
            &c,
            [Term::from(true)]
        ))
    );
}

/// Asserts that `well_formedness_asserts_with_footprint()` plus the negated
/// authorization term agrees with `check_always_allows_opt()`.
async fn assert_agrees_with_check_always_allows(src: &str, expected: bool) {
    let schema = utils::schema_from_cedarstr(SCHEMA);
    let base = SymEnv::new(&schema, &req_env()).unwrap();
    let c = compile(src, &schema, base);
    let mut compiler = CedarSymCompiler::new(LocalSolver::cvc5().unwrap()).unwrap();
    let mut asserts = well_formedness_asserts_with_footprint(&c, []).to_vec();
    asserts.push(term_factory::not(c.term().clone()));
    let raw = compiler
        .check_unsat_raw(Arc::new(asserts), c.symenv())
        .await
        .unwrap();
    let opt = compiler.check_always_allows_opt(&c).await.unwrap();
    assert_eq!(raw, opt, "disagreement for:\n{src}");
    assert_eq!(raw, expected, "unexpected result for:\n{src}");
}

#[tokio::test]
async fn wf_asserts_agree_with_check_always_allows() {
    // valid only under transitivity of the entity hierarchy
    assert_agrees_with_check_always_allows(
        r#"permit(principal, action, resource) when {
            !(principal in resource.group && resource.group in Org::"o")
                || principal in Org::"o"
        };"#,
        true,
    )
    .await;
    assert_agrees_with_check_always_allows(
        r#"permit(principal, action, resource) when {
            !(principal in Org::"o") || principal in resource.group
        };"#,
        false,
    )
    .await;
    assert_agrees_with_check_always_allows(
        "permit(principal, action, resource) when { principal.age > 18 || principal.age <= 18 };",
        true,
    )
    .await;
    assert_agrees_with_check_always_allows(
        "permit(principal, action, resource) when { principal.age > 18 };",
        false,
    )
    .await;
}

/// A caller constraint on the ancestors of a term that is only on the right of
/// `in` needs that term in the footprint for transitivity to apply to it.
#[tokio::test]
async fn wf_asserts_with_footprint_adds_transitivity_for_rhs_terms() {
    let schema = utils::schema_from_cedarstr(SCHEMA);
    let base = SymEnv::new(&schema, &req_env()).unwrap();
    let mut compiler = CedarSymCompiler::new(LocalSolver::cvc5().unwrap()).unwrap();
    // `principal` is only on the right of `in`, so the footprint is just
    // `resource.owner`.
    let c = compile(
        r#"permit(principal, action, resource)
            when { resource.owner in principal && !(resource.owner in Group::"g") };"#,
        &schema,
        base.clone(),
    );
    let principal = c.symenv().request.principal.clone();
    let user: cedar_policy::EntityTypeName = "User".parse().unwrap();
    let group: cedar_policy::EntityTypeName = "Group".parse().unwrap();
    let g: EntityUid = r#"Group::"g""#.parse().unwrap();
    // The caller's constraint: principal's only Group ancestor is `g`.
    let ancs = base
        .entities
        .ancestors_of_type(&user, &group)
        .unwrap()
        .clone();
    let pinned = term_factory::eq(
        term_factory::app(ancs, principal.clone()),
        term_factory::set_of([Term::from(g.clone())], TermType::Entity { ety: group }),
    );
    // Is the policy satisfiable? Under transitivity it is not: if
    // `resource.owner in principal` then either owner == principal, which is
    // in `g`, or principal is an ancestor of owner, and so then is `g`.
    let query = |wf: cedar_policy_symcc::Asserts| {
        Arc::new(
            wf.iter()
                .cloned()
                .chain([pinned.clone(), c.term().clone()])
                .collect::<Vec<_>>(),
        )
    };
    // Without `principal` in the footprint, owner may have principal as an
    // ancestor but not `g`, which no real entity store allows.
    let plain = well_formedness_asserts_with_footprint(&c, []);
    assert!(!compiler
        .check_unsat_raw(query(plain), c.symenv())
        .await
        .unwrap());
    let extended = well_formedness_asserts_with_footprint(&c, [principal, Term::from(g)]);
    assert!(compiler
        .check_unsat_raw(query(extended), c.symenv())
        .await
        .unwrap());
}
