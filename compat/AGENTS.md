# Language compatibility layer

Package `composition_compat`, no interpreter dependency

- `interface.rs`: language-independent Definition/Backend/Loader, versioned interface identities, mediated GuestContext and core proxy activation
- `executor.rs`: LocalSet dispatcher, local callable and undo ownership; real language objects are !Send, only handles/results cross core command boundaries
- `value.rs`: owned cross-language values and callable capabilities
- `resources.rs`: local TaskHandle and bounded StreamHandle, cooperative cancellation and close priority
- `tests/local.rs`: non-Send resource acquisition, cancelled waiters, exact thread ownership and dynamic interface identity regression tests

All local operations and inverses run via spawn_local, outside dispatcher borrows. Never hold RefCell guards across guest await or implement unsafe Send for language objects. Core Runtime::new_local keeps kernel operations on the same LocalSet as well

Only core-owned operations may directly call endpoints: use GuestContext::invoke/call to preserve cancellation-safe undo registration. Output conversion failure after acquisition must use Effect::failed with the inverse, not return Err and drop cleanup responsibility

Service handlers receive the caller's Context; handle invocation is an explicit capability delegation. Interface names are versioned nominal contracts, not structural schemas. Dynamic names map to unique core keys without static string leaks

Exported guest functions pin their creating activation via GuestContext::pin_installed, not the caller's identity. Core CallLease travels in the reply itself so cancellation cannot leak a pin. Drop releases it through a command. Reject handles from completed epochs. Provider leases protect in-flight execution, not arbitrary future external side effects

Run cargo test -p composition_compat and workspace Clippy. Shutdown runtime before executor.close. Close refuses pending/failed inverses; it must never declare resource cleanup merely because callable references were dropped
