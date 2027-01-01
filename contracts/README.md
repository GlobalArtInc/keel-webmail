# contracts

The JSON Schema of every request and answer of the API, one file per type. They are written from the
types of the server:

```
cargo run -p keel-webmail --example contracts -- contracts
```

CI writes them again and fails when they differ from what is committed.
