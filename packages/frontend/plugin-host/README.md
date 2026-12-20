# Plugin host

The host runs trusted ES modules in the renderer. A plugin needs a manifest
and a renderer module. It can contribute commands, settings and editor
extensions without being a dependency of the application.

## Startup and teardown

1. The application entry point awaits `bootPluginHost()` before importing
   `./app`. `startup.ts` handles safe mode and account selection. `catalog.ts`
   loads the manifests and checks catalog-provided hashes.
2. `Host.load()` resolves platform, version and dependency constraints before
   importing eligible plugins. `ExtensionRegistry` accepts framework hooks
   and block schemas only during synchronous `configure()`. Each plugin's
   setup runs on a draft registry so a thrown error discards its changes.
3. After the first render, `PluginStartup` connects workspace events and
   starts activation. Concurrent callers share the same activation promise.
   `context.ts` assembles the stable API and adds the framework and editor
   adapters for plugins declaring the internals tier.
4. Disabling a plugin disposes dependents first. Each `Lifetime` aborts its
   signal, then disposes subscriptions in reverse order. A fresh activation
   gets a new lifetime. Changes to startup registrations require a reload.
   Editor contributions also request a reload when an editor is mounted;
   repeated forced remounts retain detached editor hosts.

## Data and trust boundaries

- `WorkspaceBinding` tracks the active workspace, write permissions, editor
  and Yjs undo managers. `data.ts` exposes document handles. `read-blocks.ts`
  can read a closed note from local storage without opening an editor.
- Use `DocHandle.transact` for writes. Mutations check the live permission
  and workspace identity. Yjs groups changes for undo; exceptions do not
  roll back mutations already applied.
- `shared.ts` supplies the exact instances used by AFFiNE. Bundling another
  copy of Yjs, Lit, Signals or the DI runtime can break identity checks.
- Capabilities guard host APIs. Renderer plugins run with the page's
  privileges. A desktop node entry runs in an Electron utility process
  with the user's OS permissions. Install only reviewed code.

## Checks

Run `yarn workspace @affine/plugin-host test` from the repository root.
After `yarn typecheck`, run `yarn workspace @affine/plugin-host typecheck`.
The separate type check uses the declarations generated for core because
the renderer adapter also consumes core services.
