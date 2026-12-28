# Judgments on the differences

The comparison reviewer's judgment on every difference that `differences.txt` marks. All of them are outside the agreement. Each entry applies to the dark and the light image.

| Screen | Difference | Why it is outside the agreement |
|---|---|---|
| list-top, list-dir, list-huge-dir | Files with the same number of uncovered lines are in another order | The built screen puts them in path order, as `docs/spec/dashboard.md` says. The sample orders ties differently |
| list-huge, list-huge-dir | The `Synthetic data` badge is missing | The badge is placeholder content that exists only in the sample |
| list-huge-dir | 31.3% where the sample has 31.2%, and 81.3% where it has 81.2% | 5 of 16 sides is 31.25% and 13 of 16 lines is 81.25%. Rounding half up at the second decimal, as `docs/spec/coverage-report.md` says, gives the built screen's values. The sample is hand-written |
| list-filter | The sort mark is on `File ▴` where the sample has `Uncovered lines ▾`. As a consequence, the `Uncovered lines` cells sit 6-7 px further right | Filtered results are in path order, as `docs/spec/dashboard.md` says, and the mark shows the order in use. Provisional: overturned if the person says to match the sample's mark |
| file-mutants-off | 10 pixels (dark) and 14 pixels (light) at the corners of the `Mutants off` button border differ by 1 in a channel | A channel difference of 1 on a few border pixels |

file-nothing-selected, file-mutants-on, file-line-selected and file-stale are pixel-identical to the baseline.

Checked at commits 1ec6a5e, 2f4048c, ff60d39, 2c79943 and 126da68: running the check of that commit took the evidence again and gave byte-identical files.
