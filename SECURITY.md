# Security policy

Sextant stores database credentials and runs SQL against your servers, so we take security reports
seriously.

## Reporting a vulnerability

**Please don't open a public issue.** Report it privately through GitHub:
**Security → Report a vulnerability** on this repository.

Include what you can:

- the affected version or commit, and your OS
- steps to reproduce, or a proof of concept
- the impact as you understand it

## What to expect

- An acknowledgement within **7 days**.
- An assessment and a plan, or a request for details, within **14 days**.
- A fix released as soon as practical, with credit in the release notes unless you prefer to stay
  anonymous.

Please give us a reasonable time to release a fix before disclosing publicly.

## Supported versions

Until 1.0, only the latest release receives security fixes.

## Scope

In scope, for example: credential storage and handling, TLS handling, SQL executed without the
user's intent, leaking query text or data to logs, and anything in the release artifacts.
Vulnerabilities in PostgreSQL itself should go to the
[PostgreSQL security team](https://www.postgresql.org/support/security/).
