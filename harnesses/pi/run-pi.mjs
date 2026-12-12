import { readFileSync, writeFileSync } from 'node:fs';
import { hostedExtension } from './hosted-extension.mjs';

const configPath = '/config/session.json';
const tokenPath = '/config/session.token';

function loadSession() {
  let session;
  try {
    session = JSON.parse(readFileSync(configPath, 'utf8'));
  } catch {
    throw new Error('Cannot read /config/session.json as JSON');
  }
  if (!session || typeof session.session_id !== 'string' ||
      !/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(session.session_id) ||
      typeof session.sandbox !== 'boolean' || typeof session.model_id !== 'string' ||
      !/^[\x21-\x7e]{1,256}$/.test(session.model_id) || typeof session.model_url !== 'string') {
    throw new Error('Invalid hosted Pi session configuration');
  }
  const modelUrl = URL.parse(session.model_url);
  if (!modelUrl || modelUrl.protocol !== 'http:' ||
      !['127.0.0.1', '[::1]'].includes(modelUrl.hostname) ||
      modelUrl.username || modelUrl.password || modelUrl.search || modelUrl.hash) {
    throw new Error('model_url must be a loopback HTTP base URL without credentials, query, or fragment');
  }
  return {
    sessionId: session.session_id.toLowerCase(),
    sandbox: session.sandbox,
    modelId: session.model_id,
    modelUrl: `${modelUrl.origin}${modelUrl.pathname.replace(/\/+$/, '')}`,
  };
}

function loadToken() {
  let token;
  try {
    token = readFileSync(tokenPath, 'utf8').replace(/\r?\n$/, '');
  } catch {
    throw new Error('Cannot read /config/session.token');
  }
  if (!/^[A-Za-z0-9._~+/-]{1,4096}=*$/.test(token) || token.length > 4096) {
    throw new Error('Invalid sandbox session token');
  }
  return token;
}

const [mode] = process.argv.slice(2);
try {
  const config = loadSession();
  const token = config.sandbox ? loadToken() : undefined;
  process.permission.drop('fs.read', configPath);
  process.permission.drop('fs.read', tokenPath);

  writeFileSync(`${process.env.PI_CODING_AGENT_DIR}/keybindings.json`, JSON.stringify({
    'app.editor.external': [],
    'app.clipboard.pasteImage': [],
  }));
  writeFileSync(`${process.env.PI_CODING_AGENT_DIR}/settings.json`, JSON.stringify({
    retry: { enabled: false },
  }));
  const promptPath = `${process.env.PI_CODING_AGENT_DIR}/hosted-prompt`;
  writeFileSync(promptPath, config.sandbox
    ? 'You are a hosted assistant. Use the provided tools for work in the remote sandbox. File paths are relative to the repository root, not the local working directory.'
    : 'You are a hosted assistant. This session has no shell or workspace tools.');
  const { CustomEditor, VERSION, main } = await import('@earendil-works/pi-coding-agent');
  if (VERSION !== '1.10.0') throw new Error('Unexpected Pi version');
  await main([
    '--offline', '--no-approve', '--no-builtin-tools', '--no-extensions', '--no-mcp',
    '--no-skills', '--no-prompt-templates', '--no-context-files', '--no-themes',
    '--system-prompt', promptPath,
    '--session-dir', `/data/${config.sessionId}`, '--session-id', config.sessionId,
    '--provider', 'agent-plane', '--model', config.modelId, '--thinking', 'off',
    ...(mode === 'rpc' ? ['--mode', 'rpc'] : []),
  ], { extensionFactories: [hostedExtension(config, token, CustomEditor)] });
} catch (error) {
  console.error(`Hosted Pi: ${error.message}`);
  process.exitCode = 1;
}
