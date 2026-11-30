---
id: D-261130-prefixed-package-name
status: accepted
date: 2026-11-30
reopen_when: keel is published to crates.io under another name, or the umbrella prefix changes
---

# Package `evocaslab-keel`, import name `keel`

## Context

keel goes public. The org naming rule (HQ practices/naming-and-rebrand.md, rules 2-4) gives every package the umbrella
prefix `evocaslab-`, because crates.io has no namespaces and the short name `keel` is taken there. Consumers pin keel
by git tag today, and their code reads `use keel::...`.

## Drivers

- consumer code keeps `use keel::...`
- one name per package that is safe to publish later
- the public-ready check (`names`) passes

## Considered options

| Option | Fits the drivers | Cost | Hard to undo | Evidence |
| --- | --- | --- | --- | --- |
| **package `evocaslab-keel`, `[lib] name = "keel"`** (chosen) | all | one manifest line per consumer at the next tag | no: nothing is published | HQ naming-and-rebrand.md rules 2-4 |
| keep the package name `keel` | no: not publishable, check fails | none | no | <https://crates.io/crates/keel> is taken |
| rename the import to `evocaslab_keel` | no: every `use` changes | every consumer's code | no | |

## Decision

In the context of a tag-delivered library going public, facing a taken short name on crates.io, we chose the package
name `evocaslab-keel` with the library name `keel`, to achieve a publishable name without touching consumer code,
accepting that each consumer adds `package = "evocaslab-keel"` to its dependency line when it moves to the next tag.

## Consequences

- Good: `use keel::...` stays; the name can be published later without a second rename.
- Bad: one manifest change per consumer at the upgrade (a __Migration__ line in `CHANGELOG.md`); `cargo update -p`
  takes the new package name.

## Confirmation

The `names` and `package-names` checks of HQ `just repos-public-ready` read `Cargo.toml`.

## Sources

- HQ [naming-and-rebrand](https://github.com/evocaslab/hq/blob/main/practices/naming-and-rebrand.md), rules 2-4.
- Cargo reference, "Renaming dependencies in Cargo.toml" and "The `[lib]` section", <https://doc.rust-lang.org/cargo/reference/>.
