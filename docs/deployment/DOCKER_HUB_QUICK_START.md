# Docker Hub Quick Setup — 5 Minutes

Fast checklist to get toMarkdownMCP publishing to Docker Hub + the Docker MCP Registry.

---

## ✅ Checklist: 5-Minute Setup

### 1. Create a Docker Hub account (2 minutes)
- [ ] https://hub.docker.com/signup → sign up → verify email
- [ ] Note your username (this project uses `carlomagnoglobal`; put your own in the commands below if you publish a fork)

### 2. Create the repository (1 minute)
- [ ] Docker Hub → **Create Repository**
- [ ] Name: `tomarkdownmcp` · Visibility: Public
- [ ] Description: *"MCP server converting anything to Markdown — 62 tools: web capture, Obsidian vaults, RAG, text analytics"*

### 3. Build & push (2 minutes + build time)

```bash
cd /path/to/toMarkdownMCP
docker login
docker build -t carlomagnoglobal/tomarkdownmcp:latest -t carlomagnoglobal/tomarkdownmcp:vX.Y.Z .
docker push carlomagnoglobal/tomarkdownmcp:latest
docker push carlomagnoglobal/tomarkdownmcp:vX.Y.Z
```

Note: the image includes Chromium so `browser_*` tools work; expect a multi-hundred-MB image. Strip the chromium line from the Dockerfile for a slim build.

### 4. Smoke test

```bash
printf '%s\n' '{"jsonrpc":"2.0","id":"1","method":"tools/list","params":{}}' | docker run -i --rm carlomagnoglobal/tomarkdownmcp | head -c 200
```

---

Full details (overview page content, tags strategy, MCP registry linkage): [DOCKER_HUB_SETUP.md](DOCKER_HUB_SETUP.md). Registry submissions: [PUBLISH_TO_REGISTRIES.md](PUBLISH_TO_REGISTRIES.md).
