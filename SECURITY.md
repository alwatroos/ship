# Security policy

## Supported versions

Only the latest release receives security fixes.

## Reporting a vulnerability

Report it privately through GitHub:
<https://github.com/alwatroos/ship/security/advisories/new>

Do not open a public issue or pull request for a vulnerability. Include the version
(`ship --version`), your operating system, the steps to reproduce and the impact. You will get an
acknowledgement as soon as a maintainer can read the report, and a fix or a decision after the
issue is understood. Please give us time to release a fix before you disclose it.

## Scope

Examples of issues in scope: a way to make `ship` run a command the user did not ask for, to leak a
token or a secret in its output, to write outside the paths it documents, or to bypass the
`[merge].repos` allow list or the checksum check of the installers.
