# PR review — city and town names for `find --near`

Reviewed `near-city` at `1efac00` against its merge base `9f54e90` with the local `origin/main` at `604446d`. GitHub was unreachable from the workspace, so the review uses the checked-out branch and local refs.

## Merge blocker

**The README conflicts with `origin/main`.** `git merge-tree --write-tree origin/main HEAD` reports a conflict at the quick-start example. Main updated the coordinate example to include videos, while this branch adds the city-name example immediately below it. Keep both changes when updating the branch. [README.md:26](README.md#L26)

## Findings

### P2 — Keep alternate names in scripts without letter case

`useful_alternate()` rejects any string equal to its lowercase form. That also rejects names in scripts without letter case. I reproduced `castle find --near '東京'` and `castle find --near 'القاهرة'` returning “unknown place,” while `Tokyo` and `Cairo` resolved. GeoNames lists both native-script names. Limit the lowercase filter to names with cased letters, regenerate the TSV, and add a lookup test for an uncased script. [scripts/places.py:65](scripts/places.py#L65) · [GeoNames Tokyo](https://www.geonames.org/1850147/tokyo.html) · [GeoNames Cairo](https://www.geonames.org/360630/cairo.html)

### P2 — Show the resolved place when the web search has zero hits

The `near_place` label is rendered only in the branch for nonempty results. An authenticated `/api/find?near=Richmond%2C%20CA` request against the review store returned zero hits and a resolved center in British Columbia. The UI takes the “No files match” branch and hides that center, so users cannot tell which Richmond was searched. Render the resolved place for both result states. [SearchPage.tsx:328](frontend/src/pages/SearchPage.tsx#L328) · [SearchPage.tsx:400](frontend/src/pages/SearchPage.tsx#L400)

### P2 — Disambiguate qualifiers that match both a region and a country

`qualifies()` treats a country code and a region code as interchangeable matches, then population decides between them. I reproduced `castle find --near 'Richmond, CA'` searching Richmond, British Columbia, even though Richmond, California is in the dataset and `CA` is its region code. `Richmond, CA, US` selects California. When a qualifier has both interpretations among the matching places, prompt for an explicit region or country and cover both choices in a regression test. [places.rs:130](src/places.rs#L130) · [Richmond, British Columbia](data/places.tsv#L2954) · [Richmond, California](data/places.tsv#L5715)

### P3 — Keep comma-containing names searchable

The parser splits on every comma before looking up the name. `castle find --near 'Mianzhu, Deyang, Sichuan'` fails even though that exact primary name is in the dataset. The same split breaks country qualifiers that contain a comma. `Kralendijk, Bonaire, Saint Eustatius and Saba` fails while `Kralendijk, BQ` succeeds. Try the longest matching name prefix and allow a complete country qualifier to contain a comma, or define an escaping rule with regression coverage. [places.rs:137](src/places.rs#L137) · [Mianzhu](data/places.tsv#L1185) · [Country data](data/countries.tsv#L35)

### P3 — Deduplicate aliases using the same normalization as lookup

The generator uses Python’s full case folding, which equates `Gießen` and `Giessen`. The Rust lookup uses lowercase and keeps these as distinct keys, so generation can drop an ASCII spelling that lookup still needs. I reproduced `Giessen` and `Weisswasser` failing while `Gießen` and `Weißwasser` resolved. Align both normalization rules or keep the ASCII aliases through generation and let the lookup index deduplicate them. [scripts/places.py:59](scripts/places.py#L59) · [scripts/places.py:89](scripts/places.py#L89) · [places.rs:120](src/places.rs#L120)

## Verification

- `cargo test --locked` passed all 103 tests. `cargo build --locked`, `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, and `just check-frontend` passed.
- CLI and authenticated API checks against a temporary store with two GPS-tagged index rows returned the expected hits for Paris, France, the three documented Texas qualifiers, and raw coordinates. The API returned the resolved label for named searches, including a zero-hit response, and `null` for coordinates.
- The zero-hit UI finding comes from source inspection and the live API response. Headless browsers aborted on launch in this workspace.
- `git diff --check origin/main...HEAD` flagged 246 trailing tabs in the generated country TSV where the optional aliases field is empty. The check passed for the rest of the diff.
