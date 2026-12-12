# Signed pack fixtures

`minimal.pack` is the fixture pack in pack-file layout; the test
`signature_fixture_pack_is_the_fixture` keeps it equal to what the test builder writes.

`minimal.pack.sig` and `cosign.pub` come from cosign v3.1.6 (linux/amd64 release binary,
sha256 `318a99ade4156a0c4113aa983b46c0a0830fa7896a096c63121ee47b610a94c6`, matching the
release's `cosign_checksums.txt`). The key pair is a throwaway: its private half has an
empty password, signed once and was deleted afterwards. It is not stored in the repository.

```sh
COSIGN_PASSWORD= cosign generate-key-pair
cosign signing-config create --out empty-signing-config.json
COSIGN_PASSWORD= cosign sign-blob --key cosign.key --yes \
    --signing-config empty-signing-config.json --bundle minimal.bundle.json minimal.pack
```

The empty signing config lists no transparency log or timestamp service, so the run needs no
network (it was run in a network-less namespace). With `--key`, this cosign version prints
nothing to stdout; the base64 signature is the `messageSignature.signature` field of the
bundle, written to `minimal.pack.sig` with a trailing newline. The bundle is not kept. The
signature checks with cosign itself:

```sh
cosign verify-blob --key cosign.pub --signature minimal.pack.sig --insecure-ignore-tlog minimal.pack
```

`rsa.pub` is an RSA public key (SubjectPublicKeyInfo), which cosign writes only for its
non-default algorithms; the tests use it as a key that is not P-256.
