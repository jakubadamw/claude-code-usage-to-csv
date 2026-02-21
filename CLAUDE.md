# General understanding

If the project contains README.md, read it to understand the big picture of the project.

# Documentation and READMEs

- Don't capitalise every word in headings! Just the first one or names that are always capitalised.
- Use British spelling.
- End all comments with a full stop.

# Cargo.toml dependencies

- Always check what the latest major/0.x version is so as not to go down the rabbit hole of writing code compatible with an older one.
- Add the dependency to the top-level workspace Cargo.toml dependency definitions and refer to the version through `workspace = true` in the crates actually using it.
- In Cargo.toml, only mention the major version, unless it's a pre-1.0 version (0.x…), then mention both the major and minor.

# Rust code

- Prefer using `itertools` and elegant functional-like compositions of an iterator's transformations to loops and imperative code.
- When importing a trait for access to its implementations' methods when the trait does not need to be referred by name, use `use path::to::Trait as _;` syntax.
- Don't ever use single-letter variable names.

# Shell scripts and shell snippets in GitHub workflows

Don't ever use short-hand arguments (like `-x` or `-f`), use full forms (like `--extract` or `--file`).

# Validating changes

When finishing a major task that touches, do run the following to validate the changes:

## Rust code

```
cargo check --all-targets --all-features --tests
cargo clippy --locked --all-targets --tests
```
