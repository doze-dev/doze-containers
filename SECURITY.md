# Security

## Reporting a vulnerability

Please report a vulnerability privately, through GitHub: open this repository's **Security** tab and choose
**Report a vulnerability**. The report reaches the maintainers only, and we discuss and fix it with you there before
anything is public.

Please do not open a public issue, pull request or discussion for a vulnerability.

A useful report says:

- what is affected (the doze version or commit, and the operating system);
- how to reproduce it, as a series of steps or a small doze.hcl;
- what an attacker could do with it.

## What is in scope

doze runs on a developer's own machine. Of most concern is anything that lets someone other than that developer
reach or control it: a service answering beyond the machine when it should not, a module or download that is not
what the signed registry says it is, the root helpers that serve `.doze` names doing more than that, or the local
certificate authority's key leaving the machine.

doze's local-development defaults are not vulnerabilities in themselves: for example, doze-cloud accepting any access
key, or logging IAM refusals rather than enforcing them, until you switch either on.

## Supported versions

Fixes go into the latest release. doze is in beta; there are no long-term support branches yet.
