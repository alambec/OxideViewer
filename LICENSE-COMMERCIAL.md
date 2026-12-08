# OxideViewer licensing

Copyright (C) 2026 Alambec Inc.

Author: Yannick Lemaréchal, who assigned the copyright to **Alambec Inc.** Alambec Inc. is the sole copyright holder: it licenses OxideViewer under the AGPL and sells its commercial licenses.

OxideViewer is dual-licensed. You may use it under **either**:

1. the **GNU Affero General Public License, version 3 only** (`AGPL-3.0-only`), whose full text is in [`LICENSE`](LICENSE); or
2. a **commercial license** granted by Alambec Inc.

SPDX expression: `AGPL-3.0-only OR LicenseRef-OxideViewer-Commercial`.

## AGPL-3.0-only

Anyone may use, study, modify and redistribute OxideViewer under the terms of the AGPL. Its conditions include, among others:

- redistributed copies, modified or not, carry the same license and their complete corresponding source code;
- **section 13**: if you run a modified version that users interact with over a network (which is how OxideViewer is normally used, as a web application), you must offer those users the complete corresponding source code of that version, under the AGPL.

OxideViewer is provided without any warranty (sections 15 and 16 of the AGPL). It is research software, not certified as a medical device.

## Commercial license

A commercial license is for organisations that cannot or do not want to meet the conditions of the AGPL, for example to:

- integrate OxideViewer, or parts of it (such as the `oxideviewer-core` or `oxideviewer-dicomweb` crates), into proprietary software;
- run a modified version without publishing the modifications;
- distribute OxideViewer (container images, appliances, hosted offers) without the obligations of the AGPL.

The commercial license is a separate written agreement signed with Alambec Inc., which sets its terms (duration, covered sites, modules, support). **This file is not that agreement and grants no rights by itself.** Without a signed agreement, OxideViewer is available to you under the AGPL only.

Contact: Alambec Inc., contact@alambec.com

## Third-party components

Both licenses cover OxideViewer's own code only. The third-party libraries it depends on keep their own licenses (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0…), which apply to them under either option. Their texts and copyright notices are in `THIRD-PARTY-NOTICES.txt`, generated from `Cargo.lock` and served with the app (`/THIRD-PARTY-NOTICES.txt`, linked from the About dialog): keep it with any redistribution of the application. The Docker image adds, in `/usr/share/doc/oxideviewer/`, the packages of its base image with their licences, the copyleft licence texts and the written offer of their source (`IMAGE-NOTICES.txt`): keep that directory with any redistribution of the image.
