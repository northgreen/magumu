# example

A runnable Rust application using `composition_core` through a workspace path dependency

From the repository root:

```sh
cargo run -p example
```

The application:

1. Creates a provider for an in-memory event registry
2. Loads consumers A and B, each registering its own callback through a typed operation
3. Dispatches an event to both callbacks
4. Retires A and confirms B still receives events without reactivation
5. Replaces the provider and confirms B reactivates against the new binding
6. Shuts down and confirms that no listeners remain

The output includes:

```text
after removing A: 1 real listener remains, B epoch=1
after provider replacement: B epoch=2
after shutdown: 0 real listeners
```

Assertions check callback counts and activation identity. See [`src/main.rs`](src/main.rs) for the complete service, operation, activation and runtime wiring, and the [kernel guide](../core/README.md) for API contracts
