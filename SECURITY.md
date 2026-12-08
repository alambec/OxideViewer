# Security policy

## Reporting a vulnerability

Do not report security vulnerabilities in public issues. Write to **contact@alambec.com**, with "Security" in the subject, and include:

- the version of OxideViewer (shown in its About dialog, or the image tag) and how it is deployed (Docker image, OpenShift, static site, behind which PACS and identity provider);
- what an attacker can do, and the steps or a proof of concept to reproduce it;
- the configuration involved (`config.json`, nginx variables), with any secret, token or address removed.

Never send patient data: reproduce the problem on anonymized or synthetic images.

Alambec acknowledges a report within 5 business days, tells you whether it is accepted, and keeps you informed until it is fixed. Please keep the vulnerability private until a fixed version is released, or for 90 days after your report, whichever comes first; we will agree on another date with you if a fix needs longer. With your agreement, you will be credited in the release notes.

## Supported versions

Fixes go into the latest release only. Run the latest tag of the image (`ghcr.io/alambec/oxideviewer`) to receive them.

## Scope

In scope: OxideViewer's code (the web application, its workers, `config.json` handling, launch and OIDC sign-in), the `viewer` image and its nginx configuration, and the deployment files of this repository.

Out of scope, to be reported to their own maintainers: the PACS, the identity provider, the browser, and the base image's packages (nginx, Alpine), unless OxideViewer's configuration makes them vulnerable.
