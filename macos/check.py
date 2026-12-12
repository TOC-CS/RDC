"""Read-only test of the installed application's own MCP interface."""
import asyncio
import json
from pathlib import Path
from mcp import ClientSession
from mcp.client.stdio import StdioServerParameters, stdio_client
from rdc.controller import _checked_payload

async def check():
    cmd = Path(__file__).resolve().parents[1]/"MacOS/RDC"
    _checked_payload()
    cfg = StdioServerParameters(command=str(cmd),args=["--stdio"],cwd=str(Path.home()))
    async with stdio_client(cfg) as streams, ClientSession(*streams) as client:
        init = await client.initialize()
        if init.server_info.version != "0.1.0a16":
            raise RuntimeError("Unexpected RDC version")
        page = await client.list_tools()
        catalog = {t.name:t.input_schema for t in page.tools}
        if page.next_cursor or len(catalog)!=len(page.tools) or len(catalog)!=91:
            raise RuntimeError("Incomplete catalog")
        for action in ("start","status","output"):
            required = set(catalog["rdc_target_job_"+action]["required"])
            expected = {"target_device_id","idempotency_key"}
            if action=="output":
                expected.add("job_id")
            if not expected <= required:
                raise RuntimeError("Device controls incomplete")
        result = await client.call_tool("rdc_system_status",{"include_connect_profile":True})
        v = result.structured_content
        expected = {"protocol":1,"metadata_valid":True,"profile_schema":1,"scope":"local_metadata_only"}
        if (result.is_error or not v or v.get("ok") is not True or v.get("paused") is not False
                or v.get("version")!="0.1.0a16" or v.get("update_admission") != 1
                or json.dumps(v.get("connect_profile"),sort_keys=True)!=json.dumps(expected,sort_keys=True)):
            raise RuntimeError("Core Connect check failed")
        root = Path.home()/"RDC-Workspace"
        if (root.is_symlink() or not root.is_dir() or v["settings"]["roots"] != [str(root)]):
            raise RuntimeError("Workspace mismatch")
        result = await client.call_tool("rdc_file_list",{"path":str(root),"limit":1})
        if result.is_error or result.structured_content.get("ok") is not True:
            raise RuntimeError("Folder access unavailable")
        print("RDC Alpha 16 | Core Connect verified | 91 local tools | workspace accessible")

if __name__=="__main__":
    asyncio.run(asyncio.wait_for(check(),timeout=20))
