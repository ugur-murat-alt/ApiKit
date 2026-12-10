# Disposable authentication fixtures

These two RSA keys were generated solely for deterministic offline APIKit regression tests. They are public test material, carry no external account or deployment authority, and must never be used outside these tests. jsonwebtoken signs the test inputs; verification uses only the corresponding public JWKs.
