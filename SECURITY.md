# Security policy

## Supported versions

Only the latest release receives security fixes.

## Privileged components

Glanz runs unprivileged. Two parts are security-relevant:

- **`glanz-helper`**, run as root by polkit (`pkexec`) for the action `io.github.pranav-p-s.glanz.power`
  (`auth_admin_keep` for the active local session, `auth_admin` otherwise). It accepts a fixed set of
  commands, validates every battery name and value against sysfs, writes only the sysfs attribute
  that belongs to the command, never executes other programs, and only writes `/etc/glanz/power.conf`.
- **The pkexec fallback** used when the helper is not installed: `pkexec sh -c 'printf %s "$1" > "$2"'`
  with values and paths passed as arguments, never interpolated into the script. Values are checked
  before the call (`control/privileged.rs`).

## Reporting a vulnerability

Please do **not** open a public issue. Use GitHub's
[private vulnerability reporting](https://github.com/Pranav-P-S/Glanz/security/advisories/new) and
include the version, your distribution, and steps to reproduce. You can expect an answer within a
week.
