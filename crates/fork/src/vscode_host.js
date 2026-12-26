'use strict';

const realStdoutWrite = process.stdout.write.bind(process.stdout);
const PREFIX = '@@KIZRA@@';

function send(message) {
  let payload = message;
  if (typeof payload.message === 'string' && payload.message.length > 10000) {
    payload = Object.assign({}, payload, { message: payload.message.slice(0, 10000) });
  }
  realStdoutWrite(PREFIX + JSON.stringify(payload) + '\n');
}

const util = require('util');
const fs = require('fs');
const path = require('path');
const Module = require('module');

process.stdout.write = function (...args) {
  return process.stderr.write(...args);
};
for (const method of ['log', 'info', 'warn', 'error', 'debug']) {
  console[method] = function (...args) {
    process.stderr.write(util.format(...args) + '\n');
  };
}

let exiting = false;
function finish(code) {
  if (exiting) return;
  exiting = true;
  process.exitCode = code;
  realStdoutWrite('', () => process.exit(code));
  setTimeout(() => process.exit(code), 100).unref();
}

class Disposable {
  constructor(fn) {
    this._fn = typeof fn === 'function' ? fn : undefined;
    this._disposed = false;
  }
  dispose() {
    if (this._disposed) return;
    this._disposed = true;
    if (this._fn) {
      try {
        this._fn();
      } catch (err) {
        process.stderr.write('Disposable error: ' + String(err) + '\n');
      }
    }
  }
}

class EventEmitter {
  constructor() {
    this._listeners = new Set();
    this.event = (listener) => {
      this._listeners.add(listener);
      return new Disposable(() => this._listeners.delete(listener));
    };
  }
  fire(data) {
    for (const listener of Array.from(this._listeners)) {
      try {
        listener(data);
      } catch (err) {
        process.stderr.write('Event listener error: ' + String(err) + '\n');
      }
    }
  }
  dispose() {
    this._listeners.clear();
  }
}

class Uri {
  constructor(scheme, fsPath) {
    this.scheme = scheme;
    this.fsPath = fsPath;
    this.path = fsPath.replace(/\\/g, '/');
  }
  static file(filePath) {
    return new Uri('file', path.resolve(String(filePath)));
  }
  static parse(value) {
    const text = String(value || '');
    if (/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//.test(text)) {
      try {
        const parsed = new URL(text);
        const target = decodeURIComponent(parsed.pathname);
        return parsed.protocol === 'file:'
          ? Uri.file(target)
          : new Uri(parsed.protocol.replace(':', ''), target);
      } catch (err) {
        process.stderr.write('Uri.parse failed: ' + String(err) + '\n');
      }
    }
    return Uri.file(text);
  }
  toString() {
    return this.scheme === 'file'
      ? 'file://' + this.path
      : this.scheme + '://' + this.path;
  }
  with(change) {
    const scheme = change && change.scheme ? change.scheme : this.scheme;
    const fsPath = change && change.path ? String(change.path) : this.fsPath;
    return new Uri(scheme, fsPath);
  }
  joinPath(...parts) {
    return Uri.file(path.join(this.fsPath, ...parts.map(String)));
  }
}

function fsPathOf(uriOrPath) {
  if (uriOrPath && typeof uriOrPath === 'object' && uriOrPath.fsPath) {
    return uriOrPath.fsPath;
  }
  return String(uriOrPath);
}

function assertWorkspacePath(fsPath) {
  if (!workspaceRoot) return;
  const root = path.resolve(workspaceRoot);
  const target = path.resolve(fsPath);
  if (target !== root && !target.startsWith(root + path.sep)) {
    throw new Error('Kizra: workspace path is outside the open folder');
  }
}

function formatFileSizeError() {
  return new Error('Kizra: file is too large to open');
}

class Position {
  constructor(line, character) {
    this.line = line;
    this.character = character;
  }
  with(line, character) {
    return new Position(
      line === undefined ? this.line : line,
      character === undefined ? this.character : character,
    );
  }
  translate(lineDelta = 0, characterDelta = 0) {
    return new Position(this.line + lineDelta, this.character + characterDelta);
  }
  isBefore(other) {
    return this.line < other.line || (this.line === other.line && this.character < other.character);
  }
  isAfter(other) {
    return other.isBefore(this);
  }
  isEqual(other) {
    return this.line === other.line && this.character === other.character;
  }
  compareTo(other) {
    if (this.line !== other.line) return this.line < other.line ? -1 : 1;
    if (this.character !== other.character) return this.character < other.character ? -1 : 1;
    return 0;
  }
}

class Range {
  constructor(startLineOrPosition, startCharOrEnd, endLine, endChar) {
    if (startLineOrPosition instanceof Position) {
      this.start = startLineOrPosition;
      this.end = startCharOrEnd instanceof Position
        ? startCharOrEnd
        : new Position(startCharOrEnd || 0, endLine || 0);
    } else if (endLine !== undefined && endChar !== undefined) {
      this.start = new Position(startLineOrPosition, startCharOrEnd);
      this.end = new Position(endLine, endChar);
    } else {
      this.start = new Position(0, 0);
      this.end = new Position(0, 0);
    }
  }
  with(start, end) {
    return new Range(start || this.start, end || this.end);
  }
  get isEmpty() {
    return this.start.isEqual(this.end);
  }
  contains(positionOrRange) {
    if (positionOrRange instanceof Range) {
      return !positionOrRange.start.isBefore(this.start)
        && !positionOrRange.end.isAfter(this.end);
    }
    if (positionOrRange instanceof Position) {
      return !positionOrRange.isBefore(this.start)
        && !positionOrRange.isAfter(this.end);
    }
    return false;
  }
}

class Location {
  constructor(uri, rangeOrPosition) {
    this.uri = uri;
    this.range = rangeOrPosition instanceof Range
      ? rangeOrPosition
      : rangeOrPosition instanceof Position
        ? new Range(rangeOrPosition, rangeOrPosition)
        : new Range(0, 0, 0, 0);
  }
}

class Selection extends Range {
  constructor(anchorLineOrPosition, anchorCharOrEnd, activeLine, activeChar) {
    let anchor;
    let active;
    if (anchorLineOrPosition instanceof Position) {
      anchor = anchorLineOrPosition;
      active = anchorCharOrEnd instanceof Position ? anchorCharOrEnd : anchor;
    } else {
      anchor = new Position(anchorLineOrPosition, anchorCharOrEnd);
      active = new Position(activeLine, activeChar);
    }
    const start = anchor.isBefore(active) || anchor.isEqual(active) ? anchor : active;
    const end = anchor.isBefore(active) || anchor.isEqual(active) ? active : anchor;
    super(start, end);
    this.anchor = anchor;
    this.active = active;
  }
  get isReversed() {
    return this.active.isBefore(this.anchor);
  }
}

const StatusBarAlignment = { Left: 1, Right: 2 };
const ConfigurationTarget = { Global: 1, Workspace: 2, WorkspaceFolder: 3 };
const ExtensionMode = { Production: 1, Development: 2, Test: 3 };
const ProgressLocation = { SourceControl: 1, Window: 10, Notification: 15 };

class ThemeColor {
  constructor(id) {
    this.id = id;
  }
}

class ThemeIcon {
  constructor(id, color) {
    this.id = id;
    this.color = color;
  }
}

class MarkdownString {
  constructor(value = '') {
    this.value = String(value);
    this.isTrusted = false;
    this.supportHtml = false;
    this.supportThemeIcons = false;
  }
  appendText(text) {
    this.value += String(text);
    return this;
  }
  appendMarkdown(text) {
    this.value += String(text);
    return this;
  }
  appendCodeblock(code, language = '') {
    this.value += '\n```' + language + '\n' + String(code) + '\n```\n';
    return this;
  }
}

class CancellationTokenSource {
  constructor() {
    this._emitter = new EventEmitter();
    this.token = {
      isCancellationRequested: false,
      onCancellationRequested: this._emitter.event,
    };
  }
  cancel() {
    this.token.isCancellationRequested = true;
    this._emitter.fire();
  }
  dispose() {
    this._emitter.dispose();
  }
}

const extDir = process.argv[2] ? path.resolve(process.argv[2]) : process.cwd();
let pkg = {};
try {
  pkg = JSON.parse(fs.readFileSync(path.join(extDir, 'package.json'), 'utf8')) || {};
} catch (err) {
  process.stderr.write('Failed to read extension package.json: ' + String(err) + '\n');
  pkg = {};
}

const publisher = typeof pkg.publisher === 'string' ? pkg.publisher.trim().toLowerCase() : '';
const packageName = typeof pkg.name === 'string' ? pkg.name.trim().toLowerCase() : '';
const extensionId = publisher && packageName ? publisher + '.' + packageName : packageName;
const contributedCommandIds = [];
const contributesCommands = pkg.contributes && pkg.contributes.commands;
if (Array.isArray(contributesCommands)) {
  for (const entry of contributesCommands) {
    if (entry && typeof entry.command === 'string') contributedCommandIds.push(entry.command);
  }
}
let loadedEntry = null;
let activationExports;
let activationSucceeded = false;
const extensionObject = {
  id: extensionId,
  extensionPath: extDir,
  extensionUri: Uri.file(extDir),
  packageJSON: pkg,
  isActive: false,
  get exports() {
    return activationExports;
  },
  activate: async () => activationExports,
};

const configDefaults = new Map();
const contributesConfig = pkg.contributes && pkg.contributes.configuration;
if (contributesConfig && typeof contributesConfig === 'object') {
  const sections = Array.isArray(contributesConfig) ? contributesConfig : [contributesConfig];
  for (const section of sections) {
    const properties = section && section.properties;
    if (properties && typeof properties === 'object') {
      for (const [key, value] of Object.entries(properties)) {
        if (value && Object.prototype.hasOwnProperty.call(value, 'default')) {
          configDefaults.set(key, value.default);
        }
      }
    }
  }
}

const workspaceRoot = process.env.KIZRA_VSCODE_WORKSPACE || '';
const registeredCommands = new Map();
const noopDisposable = () => new Disposable(() => {});

const activeEditorEmitter = new EventEmitter();
const visibleEditorsEmitter = new EventEmitter();
const selectionEmitter = new EventEmitter();
const configEmitter = new EventEmitter();
const workspaceFoldersEmitter = new EventEmitter();
const openDocEmitter = new EventEmitter();
const closeDocEmitter = new EventEmitter();
const changeDocEmitter = new EventEmitter();
const saveDocEmitter = new EventEmitter();
const willSaveDocEmitter = new EventEmitter();
const createFilesEmitter = new EventEmitter();
const deleteFilesEmitter = new EventEmitter();
const renameFilesEmitter = new EventEmitter();
const secretsChangeEmitter = new EventEmitter();
const extensionsChangeEmitter = new EventEmitter();

const window = {
  activeTextEditor: undefined,
  visibleTextEditors: [],
  onDidChangeActiveTextEditor: activeEditorEmitter.event,
  onDidChangeVisibleTextEditors: visibleEditorsEmitter.event,
  onDidChangeTextEditorSelection: selectionEmitter.event,
  showInformationMessage(message) {
    send({ type: 'message', level: 'info', message: String(message) });
    return Promise.resolve(undefined);
  },
  showWarningMessage(message) {
    send({ type: 'message', level: 'warning', message: String(message) });
    return Promise.resolve(undefined);
  },
  showErrorMessage(message) {
    send({ type: 'message', level: 'error', message: String(message) });
    return Promise.resolve(undefined);
  },
  createOutputChannel(name) {
    const write = (value) => send({ type: 'log', message: '[' + name + '] ' + String(value) });
    return {
      name,
      append: write,
      appendLine(value) {
        write(String(value) + '\n');
      },
      replace: write,
      clear() {},
      show() {},
      hide() {},
      dispose() {},
    };
  },
  createStatusBarItem(alignmentOrId) {
    return {
      text: '',
      tooltip: undefined,
      command: undefined,
      color: undefined,
      backgroundColor: undefined,
      alignment: typeof alignmentOrId === 'number' ? alignmentOrId : StatusBarAlignment.Left,
      priority: 0,
      show() {},
      hide() {},
      dispose() {},
    };
  },
  showQuickPick() {
    return Promise.resolve(undefined);
  },
  showInputBox() {
    return Promise.resolve(undefined);
  },
  withProgress(_options, task) {
    return Promise.resolve().then(() => task(
      { report() {} },
      {
        isCancellationRequested: false,
        onCancellationRequested: () => new Disposable(() => {}),
      },
    ));
  },
  setStatusBarMessage() {
    return new Disposable(() => {});
  },
  createWebviewPanel() {
    throw new Error('Webview panels are not supported by the Kizra VS Code host yet');
  },
  registerUriHandler() {
    return new Disposable(() => {});
  },
};

const workspace = {
  workspaceFolders: workspaceRoot
    ? [{ uri: Uri.file(workspaceRoot), name: path.basename(workspaceRoot), index: 0 }]
    : undefined,
  rootPath: workspaceRoot || undefined,
  name: workspaceRoot ? path.basename(workspaceRoot) : undefined,
  getConfiguration(section) {
    function configurationKey(key) {
      return section ? section + '.' + key : key;
    }
    return {
      get(key, defaultValue) {
        const fullKey = configurationKey(key);
        if (configDefaults.has(fullKey)) return configDefaults.get(fullKey);
        if (configDefaults.has(key)) return configDefaults.get(key);
        return defaultValue;
      },
      has(key) {
        return configDefaults.has(configurationKey(key)) || configDefaults.has(key);
      },
      inspect(key) {
        const fullKey = configurationKey(key);
        const defaultValue = configDefaults.has(fullKey)
          ? configDefaults.get(fullKey)
          : configDefaults.get(key);
        return { key: fullKey, defaultValue };
      },
      update() {
        send({ type: 'log', message: 'Configuration updates are not supported by the Kizra VS Code host' });
        return Promise.resolve(undefined);
      },
    };
  },
  onDidChangeConfiguration: configEmitter.event,
  onDidChangeWorkspaceFolders: workspaceFoldersEmitter.event,
  onDidOpenTextDocument: openDocEmitter.event,
  onDidCloseTextDocument: closeDocEmitter.event,
  onDidChangeTextDocument: changeDocEmitter.event,
  onDidSaveTextDocument: saveDocEmitter.event,
  onWillSaveTextDocument: willSaveDocEmitter.event,
  onDidCreateFiles: createFilesEmitter.event,
  onDidDeleteFiles: deleteFilesEmitter.event,
  onDidRenameFiles: renameFilesEmitter.event,
  asRelativePath(target) {
    const fsPath = fsPathOf(target);
    return workspaceRoot ? path.relative(workspaceRoot, fsPath) : fsPath;
  },
  fs: {
    async readFile(uri) {
      const fsPath = fsPathOf(uri);
      assertWorkspacePath(fsPath);
      const info = await fs.promises.stat(fsPath);
      if (info.size > 10 * 1024 * 1024) throw formatFileSizeError();
      return fs.promises.readFile(fsPath);
    },
    async writeFile() {
      throw new Error('Kizra: workspace writes need the persistent extension host');
    },
    async stat(uri) {
      const fsPath = fsPathOf(uri);
      assertWorkspacePath(fsPath);
      const info = await fs.promises.stat(fsPath);
      return { type: info.isDirectory() ? 2 : 1, ctime: 0, mtime: 0, size: info.size };
    },
    async readDirectory(uri) {
      const fsPath = fsPathOf(uri);
      assertWorkspacePath(fsPath);
      const entries = await fs.promises.readdir(fsPath, { withFileTypes: true });
      return entries.map((entry) => [entry.name, entry.isDirectory() ? 2 : 1]);
    },
  },
  async openTextDocument(uriOrPath) {
    const uri = typeof uriOrPath === 'string' ? Uri.file(uriOrPath) : uriOrPath;
    const fsPath = fsPathOf(uri);
    const info = await fs.promises.stat(fsPath);
    if (info.size > 10 * 1024 * 1024) throw formatFileSizeError();
    let lineCount = 0;
    try {
      const content = await fs.promises.readFile(fsPath, 'utf8');
      lineCount = content.split('\n').length;
    } catch (err) {
      process.stderr.write('openTextDocument failed: ' + String(err) + '\n');
    }
    return {
      uri,
      fileName: fsPath,
      languageId: 'plaintext',
      lineCount,
      getText: async () => {
        const current = await fs.promises.stat(fsPath);
        if (current.size > 10 * 1024 * 1024) throw formatFileSizeError();
        return fs.promises.readFile(fsPath, 'utf8');
      },
      save: async () => false,
      isDirty: false,
      isUntitled: false,
      version: 1,
    };
  },
};

const languages = {
  registerCompletionItemProvider: noopDisposable,
  registerHoverProvider: noopDisposable,
  registerDefinitionProvider: noopDisposable,
  registerReferenceProvider: noopDisposable,
  registerDocumentSymbolProvider: noopDisposable,
  registerWorkspaceSymbolProvider: noopDisposable,
  registerDocumentFormattingEditProvider: noopDisposable,
  registerDocumentRangeFormattingEditProvider: noopDisposable,
  registerCodeActionsProvider: noopDisposable,
  registerCodeLensProvider: noopDisposable,
  registerDocumentLinkProvider: noopDisposable,
  registerDocumentHighlightProvider: noopDisposable,
  registerFoldingRangeProvider: noopDisposable,
  registerInlayHintsProvider: noopDisposable,
  registerSelectionRangeProvider: noopDisposable,
  registerRenameProvider: noopDisposable,
  registerSignatureHelpProvider: noopDisposable,
  registerCallHierarchyProvider: noopDisposable,
  registerTypeHierarchyProvider: noopDisposable,
  registerSemanticTokensProvider: noopDisposable,
  registerDocumentSemanticTokensProvider: noopDisposable,
  registerDocumentRangeSemanticTokensProvider: noopDisposable,
  setLanguageConfiguration: noopDisposable,
  createDiagnosticCollection(name) {
    return {
      name,
      set() {},
      delete() {},
      clear() {},
      dispose() {},
      forEach() {},
    };
  },
  getLanguages() {
    return Promise.resolve([]);
  },
  match() {
    return Promise.resolve(0);
  },
};

const vscode = {
  version: '1.151.1',
  Disposable,
  EventEmitter,
  Uri,
  Position,
  Range,
  Location,
  Selection,
  StatusBarAlignment,
  ConfigurationTarget,
  ExtensionMode,
  ProgressLocation,
  ThemeColor,
  ThemeIcon,
  MarkdownString,
  CancellationTokenSource,
  commands: {
    registerCommand(id, callback) {
      registeredCommands.set(id, callback);
      return new Disposable(() => {
        if (registeredCommands.get(id) === callback) {
          registeredCommands.delete(id);
        }
      });
    },
    async executeCommand(id, ...args) {
      const command = String(id);
      const builtin = command === 'setContext'
        || command.startsWith('vscode.')
        || command.startsWith('workbench.')
        || command.startsWith('_');
      if (builtin) return undefined;
      const callback = registeredCommands.get(command);
      if (typeof callback !== 'function') {
        throw new Error('Command not found: ' + command);
      }
      return callback(...args);
    },
    getCommands() {
      return Promise.resolve(Array.from(new Set([...contributedCommandIds, ...registeredCommands.keys()])));
    },
  },
  window,
  workspace,
  languages,
  extensions: {
    getExtension(id) {
      return extensionId && String(id).toLowerCase() === extensionId
        ? extensionObject
        : undefined;
    },
    all: [extensionObject],
    onDidChange: extensionsChangeEmitter.event,
  },
  env: {
    appName: 'Kizra',
    appRoot: extDir,
    language: 'en',
    uiKind: 1,
    openExternal: async () => true,
    clipboard: {
      readText: async () => '',
      writeText: async () => {},
    },
    asExternalUri: async (uri) => uri,
  },
  tasks: {
    registerTaskProvider: noopDisposable,
  },
  debug: {
    registerDebugAdapterTrackerFactory: noopDisposable,
    registerDebugConfigurationProvider: noopDisposable,
  },
  authentication: {
    getSession: async () => undefined,
  },
};

const originalLoad = Module._load;
Module._load = function (request, parent, isMain) {
  if (request === 'vscode') return vscode;
  return originalLoad.apply(this, arguments);
};

function createMemento() {
  const values = new Map();
  return {
    get(key, defaultValue) {
      return values.has(key) ? values.get(key) : defaultValue;
    },
    async update(key, value) {
      values.set(key, value);
    },
    keys() {
      return Array.from(values.keys());
    },
    setKeysForSync() {},
  };
}

const context = {
  subscriptions: [],
  extensionPath: extDir,
  extensionUri: Uri.file(extDir),
  globalState: createMemento(),
  workspaceState: createMemento(),
  secrets: {
    get: async () => {
      throw new Error('Kizra: secrets need the persistent extension host');
    },
    store: async () => {
      throw new Error('Kizra: secrets need the persistent extension host');
    },
    delete: async () => {
      throw new Error('Kizra: secrets need the persistent extension host');
    },
    onDidChange: secretsChangeEmitter.event,
  },
  environmentVariableCollection: {
    replace() {},
    append() {},
    prepend() {},
    get() {},
    delete() {},
    clear() {},
    forEach() {},
    persistent: false,
    description: undefined,
  },
  extensionMode: ExtensionMode.Production,
  extension: undefined,
  storagePath: undefined,
  globalStoragePath: undefined,
  logPath: undefined,
  asAbsolutePath: (relativePath) => path.join(extDir, String(relativePath)),
};

function disposeSubscriptions() {
  for (const item of context.subscriptions) {
    try {
      if (item && typeof item.dispose === 'function') item.dispose();
    } catch (err) {
      process.stderr.write('Subscription dispose error: ' + String(err) + '\n');
    }
  }
  context.subscriptions.length = 0;
}

async function main() {
  const commandId = process.env.KIZRA_VSCODE_COMMAND;
  const mainRel = typeof pkg.main === 'string' && pkg.main ? pkg.main : './extension.js';
  const entryPath = path.resolve(extDir, mainRel);
  if (entryPath !== extDir && !entryPath.startsWith(extDir + path.sep)) {
    send({ type: 'error', message: 'Extension main entry is outside its directory: ' + mainRel });
    finish(1);
    return;
  }
  let entry;
  try {
    entry = require(entryPath);
  } catch (err) {
    send({ type: 'error', message: 'Failed to load extension: ' + ((err && err.stack) || String(err)) });
    finish(1);
    return;
  }
  loadedEntry = entry;
  context.extension = extensionObject;

  const activate = typeof entry.activate === 'function'
    ? entry.activate
    : (typeof entry === 'function' ? entry : null);
  let exitCode = 0;
  try {
    if (activate) {
      const result = await activate.call(entry, context);
      if (result !== undefined) activationExports = result;
    }
    extensionObject.isActive = true;
    activationSucceeded = true;
    if (commandId) {
      const callback = registeredCommands.get(commandId);
      if (typeof callback !== 'function') {
        send({ type: 'error', message: 'Extension did not register command "' + commandId + '"' });
        exitCode = 1;
      } else {
        const result = await callback();
        send({ type: 'done', result: typeof result === 'string' ? result : undefined });
      }
    } else {
      send({ type: 'done' });
    }
  } catch (err) {
    send({ type: 'error', message: String((err && err.stack) || err) });
    exitCode = 1;
  }
  if (activationSucceeded && entry && typeof entry.deactivate === 'function') {
    try {
      await entry.deactivate.call(entry);
    } catch (err) {
      process.stderr.write('Extension deactivate error: ' + String(err) + '\n');
    }
  }
  disposeSubscriptions();
  finish(exitCode);
}

main().catch((err) => {
  send({ type: 'error', message: String((err && err.stack) || err) });
  finish(1);
});
