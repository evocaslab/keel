# The root justfile only imports modules: one module per area in just/<module>.just.
# `just` lists every recipe with its one-line description.

# quality.just: the gate (q-check) and the ommascan static scan (q-ommascan).
import 'just/quality.just'
import 'just/git.just'
import 'just/docs.just'
import 'just/setup.just'
import 'just/claude.just'
import 'just/release.just'
import 'just/library.just'

# List all recipes
[private]
@default:
    just --list --unsorted --justfile {{ justfile() }}
