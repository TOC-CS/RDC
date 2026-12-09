import json
import unittest
from unittest.mock import AsyncMock,patch
from tests.test_relay_v2 import Peer,operation
from rdc.relay_v2 import V2SocketGateway
from rdc.relay import RelayTransientError


class Delivery(unittest.IsolatedAsyncioTestCase):
    async def setup_peer(self,limit):
        peer=Peer()
        g=V2SocketGateway(peer,wait_timeout=.1)
        peer.incoming(dict(version=2,type='heartbeat_ack',maxInlineResultBytes=limit))
        await g.poll(claim=False)
        return peer,g,g._claimed(dict(operation=operation('large')))

    async def test_negotiated_media_stays_on_socket(self):
        peer,g,op=await self.setup_peer(1048576)
        peer.incoming(dict(version=2,type='result_ack',id=op.operation_id,duplicate=False))
        raw=json.dumps({'data':'x'*400000})
        await g.submit(op,raw)
        self.assertEqual(peer.outbound[-1]['resultJson'],raw)

    async def test_old_or_invalid_advertisement_and_escaped_envelope_use_bulk(self):
        for limit,raw in [(None,'x'*300000),(True,'x'*300000),(-1,'x'*300000),
                          (1048576,'"'*900000),(1048576,'é'*524289)]:
            peer,g,op=await self.setup_peer(limit)
            with patch.object(g,'submit_bulk',new_callable=AsyncMock) as bulk:
                await g.submit(op,raw)
                bulk.assert_awaited_once_with(op,raw)

    async def test_ack_deadline_survives_unrelated_wake_hints(self):
        import asyncio
        peer,g,op=await self.setup_peer(1048576)
        async def hints():
            await asyncio.sleep(.015)
            return '{"version":2,"type":"work_available"}'
        peer.recv=hints
        with self.assertRaises(RelayTransientError):
            await asyncio.wait_for(g.submit(op,'{}'),.8)
