"""Regenerate the local search corpus from the skill and public MCP catalog."""
import json
from pathlib import Path

here = Path(__file__).resolve().parent
catalog = here.parents[1] / "plan/examples/schemas/aifina-dev-mcp-tools.v1.schema.json"
tools = json.loads(catalog.read_text())["oneOf"]
lines = [here.joinpath("SKILL.md").read_text().split("---\n", 2)[2].strip(), "", "# Developer MCP v1", ""]
for tool in tools:
    fields = tool["properties"]
    args = ", ".join(fields["arguments"]["properties"])
    lines.append(f'{fields["toolName"]["const"]}({args})')
base = here.joinpath("extension-guide.txt").read_text()
here.parent.joinpath("llms-full.txt").write_text(base + "\n# Enterprise add-ons\n\n" + "\n".join(lines) + "\n")
