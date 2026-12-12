import { request } from 'node:http';

export const sandboxToolFields = {
  read: ['path'],
  write: ['path', 'content'],
  edit: ['path', 'oldText', 'newText'],
  bash: ['command'],
};

const maxRequestBytes = 1024 * 1024;
const maxResponseBytes = 128 * 1024;

export function createSandboxClient(token, {
  socketPath = '/run/agent-plane/sandbox.sock',
  timeoutMs = 60_000,
} = {}) {
  return async function callSandbox(tool, args, signal) {
    const fields = Object.hasOwn(sandboxToolFields, tool) && sandboxToolFields[tool];
    if (!fields || !args || Object.keys(args).length !== fields.length ||
        !fields.every(field => Object.hasOwn(args, field) && typeof args[field] === 'string')) {
      throw new Error('Invalid sandbox tool arguments');
    }
    const body = JSON.stringify({ tool, arguments: Object.fromEntries(fields.map(field => [field, args[field]])) });
    const size = Buffer.byteLength(body);
    if (size > maxRequestBytes) throw new Error('Sandbox request exceeds byte limit');
    signal?.throwIfAborted();
    const deadline = AbortSignal.timeout(timeoutMs);
    const requestSignal = signal ? AbortSignal.any([signal, deadline]) : deadline;

    return new Promise((resolve, reject) => {
      const transportError = () => reject(new Error(deadline.aborted ? 'Sandbox request timed out' :
        signal?.aborted ? 'Sandbox request cancelled' : 'Sandbox connection failed'));
      const req = request({
        socketPath,
        path: '/v1/tools',
        method: 'POST',
        agent: false,
        maxHeaderSize: 8192,
        headers: {
          Authorization: `Bearer ${token}`,
          'Content-Type': 'application/json',
          'Content-Length': size,
        },
        signal: requestSignal,
      }, res => {
        res.on('error', transportError);
        if (res.statusCode !== 200) {
          reject(new Error(`Sandbox returned HTTP ${res.statusCode}`));
          res.destroy();
          return;
        }
        const chunks = [];
        let bytes = 0;
        res.on('data', chunk => {
          bytes += chunk.length;
          if (bytes > maxResponseBytes) {
            reject(new Error('Sandbox response exceeds byte limit'));
            res.destroy();
          } else {
            chunks.push(chunk);
          }
        });
        res.on('end', () => {
          let result;
          try {
            result = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(Buffer.concat(chunks)));
          } catch {
            reject(new Error('Invalid sandbox response'));
            return;
          }
          if (typeof result?.stdout !== 'string' || typeof result.stderr !== 'string' ||
              !Number.isSafeInteger(result.exit_code)) {
            reject(new Error('Invalid sandbox response'));
            return;
          }
          resolve(result);
        });
      });
      req.on('error', transportError);
      req.end(body);
    });
  };
}

export function shellOutput({ stdout, stderr }) {
  return [stdout, stderr].filter(Boolean).join(stdout.endsWith('\n') ? '' : '\n');
}
