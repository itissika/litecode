# NocoDB

Airtable-style database UI. LiteCode installs the pinned NocoDB package into the
managed app directory and starts it on loopback.

- Data lives in this workspace under `.litecode/apps/nocodb/` with a persistent per-workspace port so sessions survive restarts.
- The first install downloads the npm package; later starts are fast.
- Uninstall removes the app directory but keeps workspace data.
- Create bases and tables in the app's own UI.
- To let an agent read or write those tables, paste NocoDB's MCP URL and token into **Workspace MCP** below to write a port-independent `litecode app-mcp` entry into `.litecode/mcp.json`, then enable `mcp_nocodb` in Settings → Agents.
