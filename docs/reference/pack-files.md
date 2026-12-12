# Pack files

A pack file holds the files of one rule pack in one byte string. The built-in packs and the files
`--pack` reads have the same content.

## Layout

All numbers are big-endian; nothing is compressed or padded.

| part | content |
|---|---|
| magic | the line `notar-pack 1` |
| entry, repeated | path length (`u32`), path (UTF-8, `/`-separated, relative to the pack root), content length (`u64`), content |

The first entry is `manifest.xml`. A path occurs once and has no empty, `.` or `..` segment. The
file ends with its last entry.

## Manifest

`manifest.xml` names the pack and lists every other file with its SHA-256, which is checked when the
pack is loaded.

| attribute or element | meaning |
|---|---|
| `pack@name`, `pack@version` | the pack and its release, as the report's `pack` member shows them |
| `pack@family` | the packs of one family are versions of the same rules; the version valid on the invoice's date judges it |
| `validity@start`, `validity@end` | the first and last day, inclusive, the version applies; no `end` means open |
| `file@path`, `file@sha256` | a file of the pack and its checksum |

A pack with a changed file, a missing file or a path outside the pack is refused.

## Signatures

A signature is the base64 text `cosign sign-blob --key cosign.key <pack file>` produces: an ASN.1 DER
ECDSA signature over the SHA-256 of the whole pack file. A trailing newline is fine. A public key
is the PEM `PUBLIC KEY` of an ECDSA P-256 key pair, the `cosign.pub` that
`cosign generate-key-pair` writes. A private key or an RSA key is refused.

## Commands

```text
python3 tools/packs/build.py --load-only [DIR]
python3 tools/packs/build.py --check FILE [FILE ...]
python3 tools/packs/sign.py --key COSIGN.KEY FILE [FILE ...]
```

| command | effect |
|---|---|
| `build.py --load-only [DIR]` | writes the loadable packs to `DIR` (default `$NOTAR_CORPUS/packs`) and prints `<sha256>  <file name>` for each |
| `build.py --check FILE...` | compares each pack file with a rebuild and prints `<pack>: identical` or `<pack>: differs from the rebuild` |
| `sign.py --key KEY FILE...` | writes `FILE.sig` with cosign, without contacting a transparency log; needs `cosign` on `PATH`, and the key's password from its prompt or `COSIGN_PASSWORD` |

Exit status of `build.py`: 0 written or identical, 1 refused or different, 2 usage error.
