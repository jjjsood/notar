# Security policy

Notar reads invoices from other people, so a flaw in parsing, limits or rule loading can affect
everyone who runs it on files they did not write.

## Reporting a vulnerability

Report it privately through GitHub's
[private vulnerability reporting](https://github.com/jjjsood/notar/security/advisories/new)
(**Security → Report a vulnerability**). Do not open a public issue.

Include the version (release archive name or container image tag), the command, and if possible a
minimal input that shows the problem. Replace personal data in any invoice you attach.

## What happens next

- You get a first answer within 72 hours.
- We confirm the problem, agree on a disclosure date with you and prepare the fix.
- The fix ships with a GitHub security advisory, and a CVE is requested for it. You are credited
  unless you ask not to be.

## Supported versions

Notar is in beta (0.x). Fixes go into the next release; earlier 0.x releases get no backports.
