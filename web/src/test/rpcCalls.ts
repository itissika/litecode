/**
 * First two args of every RPC call. The optional workspace id that follows is
 * transport scope, not part of the contract a test asserts.
 */
export function rpcCalls(mock: unknown): unknown[][] {
  const calls = (mock as { mock: { calls: unknown[][] } }).mock.calls;
  return calls.map(([method, params]) => [method, params]);
}
