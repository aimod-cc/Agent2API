// Agent2API MCP Streamable HTTP bridge
'use strict';

const readline = require('node:readline');

const ENDPOINT = String(process.env.AGENT2API_MCP_ENDPOINT || '').trim();
const TIMEOUT_MS = Number(process.env.AGENT2API_MCP_TIMEOUT_MS) > 0
  ? Number(process.env.AGENT2API_MCP_TIMEOUT_MS)
  : 180000;

function parseHeaders() {
  const raw = process.env.AGENT2API_MCP_HEADERS || '';
  if (!raw.trim()) return {};
  try {
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
    const out = {};
    for (const [key, value] of Object.entries(parsed)) {
      if (typeof key === 'string' && key.trim() && typeof value === 'string') {
        out[key.trim()] = value;
      }
    }
    return out;
  } catch {
    return {};
  }
}

const EXTRA_HEADERS = parseHeaders();
let sessionId = '';
let pending = 0;
let stdinClosed = false;

function log(message) {
  process.stderr.write(`[mcp-http-bridge] ${message}\n`);
}

function send(message) {
  if (message && typeof message === 'object') {
    process.stdout.write(`${JSON.stringify(message)}\n`);
  }
}

function rpcError(id, code, message) {
  if (id === undefined || id === null) return;
  send({ jsonrpc: '2.0', id, error: { code, message } });
}

function maybeExit() {
  if (stdinClosed && pending === 0) process.exit(0);
}

function emitSseText(text) {
  const events = text.replace(/\r\n/g, '\n').split('\n\n');
  for (const block of events) {
    const dataLines = [];
    for (const line of block.split('\n')) {
      if (line.startsWith('data:')) {
        dataLines.push(line.slice(5).trimStart());
      }
    }
    if (!dataLines.length) continue;
    const payload = dataLines.join('\n').trim();
    if (!payload || payload === '[DONE]') continue;
    try {
      const parsed = JSON.parse(payload);
      if (Array.isArray(parsed)) {
        for (const item of parsed) send(item);
      } else {
        send(parsed);
      }
    } catch (error) {
      log(`ignored non-JSON SSE event: ${(error && error.message) || String(error)}`);
    }
  }
}

async function forwardMessage(message) {
  const hasId = Boolean(message && typeof message === 'object' && !Array.isArray(message) && message.id !== undefined && message.id !== null);
  const id = hasId ? message.id : null;
  if (!ENDPOINT) {
    rpcError(id, -32603, 'AGENT2API_MCP_ENDPOINT is missing; reinstall from the Agent2API panel.');
    return;
  }

  const headers = {
    ...EXTRA_HEADERS,
    'content-type': 'application/json',
    accept: 'application/json, text/event-stream',
  };
  if (sessionId) headers['mcp-session-id'] = sessionId;

  let response;
  try {
    response = await fetch(ENDPOINT, {
      method: 'POST',
      headers,
      body: JSON.stringify(message),
      signal: AbortSignal.timeout(TIMEOUT_MS),
    });
  } catch (error) {
    rpcError(id, -32000, `Cannot reach MCP endpoint: ${(error && error.message) || String(error)}`);
    return;
  }

  const nextSession = response.headers.get('mcp-session-id');
  if (nextSession) sessionId = nextSession;

  if (response.status === 202 || response.status === 204) {
    return;
  }

  let bodyText = '';
  try {
    bodyText = await response.text();
  } catch (error) {
    rpcError(id, -32000, `Failed to read MCP response: ${(error && error.message) || String(error)}`);
    return;
  }

  if (!response.ok) {
    let detail = `HTTP ${response.status}`;
    try {
      const parsed = JSON.parse(bodyText);
      if (parsed && parsed.error && parsed.error.message) detail = String(parsed.error.message);
      else if (parsed && parsed.message) detail = String(parsed.message);
    } catch {
      if (bodyText.trim()) detail = `${detail}: ${bodyText.trim().slice(0, 240)}`;
    }
    rpcError(id, -32000, `Remote MCP error: ${detail}`);
    return;
  }

  if (!bodyText.trim()) return;

  const contentType = (response.headers.get('content-type') || '').toLowerCase();
  if (contentType.includes('text/event-stream')) {
    emitSseText(bodyText);
    return;
  }

  try {
    const parsed = JSON.parse(bodyText);
    if (Array.isArray(parsed)) {
      for (const item of parsed) send(item);
    } else {
      send(parsed);
    }
  } catch (error) {
    rpcError(id, -32603, `Invalid JSON response from MCP endpoint: ${(error && error.message) || String(error)}`);
  }
}

function main() {
  if (!ENDPOINT) {
    log('AGENT2API_MCP_ENDPOINT is not set');
  }
  const rl = readline.createInterface({ input: process.stdin, terminal: false });
  rl.on('line', (line) => {
    const text = line.trim();
    if (!text) return;
    let message;
    try {
      message = JSON.parse(text);
    } catch {
      send({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'Parse error' } });
      return;
    }
    pending += 1;
    void forwardMessage(message)
      .catch((error) => {
        log(`forward error: ${(error && error.message) || String(error)}`);
        const id = message && !Array.isArray(message) ? message.id : null;
        rpcError(id, -32603, (error && error.message) || String(error));
      })
      .finally(() => {
        pending -= 1;
        maybeExit();
      });
  });
  rl.on('close', () => {
    stdinClosed = true;
    maybeExit();
  });
}

main();
