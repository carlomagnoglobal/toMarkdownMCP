# Instructions for AI assistants

## Release tags

**While the repository is private**, do not create or push a version tag (`v*`) unless the maintainer explicitly asks for that release. The maintainer decides when to release, to avoid using up the free GitHub Actions minutes.

- This also covers `gh release create` (it creates the tag if it is missing) and starting or rerunning the Release or Docker workflows by hand.
- Merging work is not a request to release it, and approval for one release does not carry over to the next.

**While the repository is public**, this restriction does not apply, because standard GitHub runners are free there.

Check the visibility before every tag, since it can change:

```bash
gh repo view --json visibility -q .visibility
```

If it cannot be determined, treat the repository as private.

The release steps are in [docs/deployment/RELEASE.md](docs/deployment/RELEASE.md).
