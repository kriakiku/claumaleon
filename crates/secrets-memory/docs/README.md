# claumaleon-secrets-memory

`SecretStore` in process memory for tests. Holds at most `MAX_ENTRIES` (1024) secrets; a new name beyond that is `SecretError::Full`. Values are wiped when replaced, deleted or dropped. Runs the contract's conformance suite.
