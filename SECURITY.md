# Security

freezeshot takes pictures of the screen as the user running it, and `freezeshot serve` listens on a socket in
`$XDG_RUNTIME_DIR` that only that user should be able to reach. Security issues are ways for another user to make it
take a picture, to read one, or to make `serve` write anywhere but to the folder it was started with.

Please report them privately, through
[GitHub's vulnerability reporting](https://github.com/nikarh/freezeshot/security/advisories/new), not in a public issue.
