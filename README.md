# next-agents

Rust agent infrastructure with a dynamic composition kernel in [`core/`](core/README.md)

The kernel runs trusted in-process components, tracks reversible effects, and coordinates dependency-aware activation, retirement and replacement without restarting unrelated components

```sh
cargo run --manifest-path core/Cargo.toml --example composition
cargo test --manifest-path core/Cargo.toml
```

See the [kernel guide](core/README.md) for the component API, isolation realms, runtime interception, and recovery guarantees
