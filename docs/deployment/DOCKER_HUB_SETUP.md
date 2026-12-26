# Docker Hub Setup — Full Guide

Publishing toMarkdownMCP images to Docker Hub, in depth. For the 5-minute version see [DOCKER_HUB_QUICK_START.md](DOCKER_HUB_QUICK_START.md).

## 1. Account & repository

1. Create/log into https://hub.docker.com
2. **Create Repository** → name `tomarkdownmcp`, public.
3. Fill the repository **Overview** (this becomes your registry listing):

```markdown
# toMarkdownMCP

Rust MCP server that converts anything to Markdown and adds a knowledge toolkit:
62 tools over JSON-RPC stdio — document/office/web conversion, Chromium browser
capture with human-in-the-loop, full Obsidian vault intelligence, RAG chunking &
retrieval, and provider-aware text/token analytics. Ships a terminal Markdown
viewer in the same binary.

## Usage
docker run -i --rm carlomagnoglobal/tomarkdownmcp

## Claude Desktop
{"mcpServers":{"toMarkdown":{"command":"docker","args":["run","-i","--rm","carlomagnoglobal/tomarkdownmcp"]}}}

Source: https://github.com/carlomagnoglobal/toMarkdownMCP (MIT)
```

## 2. Tagging strategy

| Tag | Meaning |
|---|---|
| `latest` | most recent release |
| `vX.Y.Z` (e.g. `v0.5.0`) | immutable, same as the git tag |

Pushing a `v*` git tag publishes both, for amd64 and arm64, through `.github/workflows/docker.yml`. To do it by hand:

```bash
VERSION=vX.Y.Z
docker build -t carlomagnoglobal/tomarkdownmcp:latest -t carlomagnoglobal/tomarkdownmcp:$VERSION .
docker push carlomagnoglobal/tomarkdownmcp:latest && docker push carlomagnoglobal/tomarkdownmcp:$VERSION
```

## 3. Image notes

- Multi-stage build: `rust:1.98-trixie` builder → `debian:trixie-slim` runtime.
- The runtime stage installs **chromium** + fonts so `browser_open_url` / `browser_capture_markdown` work headless inside the container (`CHROME=/usr/bin/chromium` is set). Delete those lines for a slim (~100MB) image without browser tools.
- Volumes: mount your documents with `-v /host/notes:/data` and pass container paths (`/data/...`) in tool arguments.
- `-i` is required — MCP runs over stdin/stdout.

## 4. Multi-arch (optional)

```bash
docker buildx create --use --name multi 2>/dev/null || docker buildx use multi
docker buildx build --platform linux/amd64,linux/arm64 \
  -t carlomagnoglobal/tomarkdownmcp:latest -t carlomagnoglobal/tomarkdownmcp:$VERSION --push .
```

## 5. Docker MCP Registry

Once the image is public on Docker Hub, submit it to the Docker MCP Registry — steps and copy in [MCP_REGISTRIES_GUIDE.md](MCP_REGISTRIES_GUIDE.md).
