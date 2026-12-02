# Contributing

Issues and pull requests are welcome: a board it routes badly (with the board, if you can share it), a
KiCad rule it refuses or gets wrong, a missing feature.

Plumb is offered under the AGPL-3.0 and, to those who need other terms, under a commercial license. To
keep that possible, contributions are accepted on one condition: by submitting a contribution you agree
that it is your own work, that you have the right to submit it, and that you grant Michael Grundvig a
perpetual, worldwide, irrevocable, royalty-free license to use, change and distribute it under the
AGPL-3.0 and under any other license, including commercial ones. You keep the copyright in your
contribution. A pull request that cannot accept this cannot be merged.

Before a pull request: `cargo test`, and if routing changed, `tools/corpus.sh` before and after (it should
not lose a complete board or add a violation).
