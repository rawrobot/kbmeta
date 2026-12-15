# Running pi against the local model server

[pi](https://github.com/earendil-works/pi-coding-agent) (`pi`, 1.10.0) can
drive the knowledge base as a local agent, using the model server on
`localhost:1234` (Qwen3-4B).

## Use the Anthropic endpoint, not the OpenAI one

The server's OpenAI-style endpoint (`/v1/chat/completions`) silently drops
any message whose `content` is a list of parts (`[{"type":"text",...}]`).
pi sends messages that way, so the model never sees the request and replies
"Hello! How can I help?". The Anthropic-style endpoint (`/v1/messages`)
handles lists, and tool calls work through it.

## models.json

Put this in `<agent-dir>/models.json` (default agent dir: `~/.pi/agent`):

```json
{
  "providers": {
    "localanth": {
      "baseUrl": "http://localhost:1234",
      "api": "anthropic-messages",
      "apiKey": "local",
      "models": [
        { "id": "default", "name": "default", "contextWindow": 32768, "maxTokens": 8192,
          "reasoning": false, "input": ["text"],
          "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 } }
      ]
    }
  }
}
```

`baseUrl` has no `/v1`: pi adds `/v1/messages` itself.

## Finding notes

From the knowledge-base root, with `okf-meta` on `PATH`
(`cargo install --path .`):

```
pi -p --provider localanth --model default --thinking off \
   --tools read,bash --no-session --no-context-files \
   --no-extensions --no-mcp --no-skills --no-prompt-templates \
   "Read .kb-meta/agent/search.md and follow it. Request: <what to find>"
```

- `--tools read,bash`: no edit or write tools. `bash` is still
  unrestricted, so try new prompts on a copy of the knowledge base.
- `--thinking off`: Qwen3 thinks at length by default; most of a run's
  time goes there.
- Add `--agent-dir <dir>` to keep this provider apart from `~/.pi/agent`.
- `--mode json` prints every step (tool calls and results) as JSON lines,
  useful when a run stalls.
