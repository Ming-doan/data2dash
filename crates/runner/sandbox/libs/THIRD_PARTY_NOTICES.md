# Third-Party Notices for Bundled Sandbox Libraries

The files in `crates/runner/sandbox/libs/` bundle the following pinned open-source
packages. All licenses are compatible with Apache-2.0.

## 1. `lib_html.mjs` — `node-html-parser@9.0.23` (MIT)

Source: `npm:node-html-parser@9.0.23`

Copyright 2019 Tao Qiufeng (MIT License)

Transitive dependencies bundled inside `lib_html.mjs`:

- `boolbase@2.0.0` (ISC) — Copyright (c) 2014-2015, Felix Boehm
- `css-select@7.0.0` (BSD-2-Clause) — Copyright (c) Felix Böhm
- `css-what@8.1.0` (BSD-2-Clause) — Copyright (c) Felix Böhm
- `dom-serializer@3.2.0` (MIT) — Copyright © 2022 The Cheerio contributors
- `domelementtype@3.0.0` (BSD-2-Clause) — Copyright (c) Felix Böhm
- `domhandler@6.0.1` (BSD-2-Clause) — Copyright (c) Felix Böhm
- `domutils@4.1.2` (BSD-2-Clause) — Copyright (c) Felix Böhm
- `entities@8.1.0` / `entities@9.0.0` (BSD-2-Clause) — Copyright (c) Felix Böhm
- `nth-check@3.0.1` (BSD-2-Clause) — Copyright (c) Felix Böhm

## 2. `lib_csv.mjs` — `@std/csv@1.0.6` (MIT)

Source: `jsr:@std/csv@1.0.6`

Copyright 2018-2022 the Deno authors (MIT License)

## 3. `lib_date.mjs` — `date-fns@4.4.0` (MIT)

Source: `npm:date-fns@4.4.0`

Copyright (c) 2021 Sasha Koss and Lesha Koss https://kossnocorp.mit-license.org (MIT License)

## 4. `lib_stats.mjs` — `simple-statistics@8.0.0` (ISC)

Source: `npm:simple-statistics@8.0.0`

Copyright (c) 2014, Tom MacWright (ISC License)

---

### Full License Texts

#### MIT License (applies to `node-html-parser`, `dom-serializer`, `@std/csv`, `date-fns`)

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies
of the Software, and to permit persons to whom the Software is furnished to do
so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

#### BSD-2-Clause License (applies to `css-select`, `css-what`, `domelementtype`, `domhandler`, `domutils`, `entities`, `nth-check`)

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

Redistributions of source code must retain the above copyright notice, this list
of conditions and the following disclaimer.

Redistributions in binary form must reproduce the above copyright notice, this
list of conditions and the following disclaimer in the documentation and/or
other materials provided with the distribution.

THIS IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY
EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

#### ISC License (applies to `simple-statistics`, `boolbase`)

Permission to use, copy, modify, and/or distribute this software for any purpose
with or without fee is hereby granted, provided that the above copyright notice
and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH
REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND
FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT,
INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM
LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR
OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR
PERFORMANCE OF THIS SOFTWARE.
