# fix-docs-questions-answered-quote

## What changed

`just docs-questions --answered` quotes its search term, so it lists the answered questions. Before, the shell read
`>0` as a redirect: nothing was listed and a file named `0` was written. The empty `0` committed that way is removed.
