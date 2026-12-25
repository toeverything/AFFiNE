const result = await Bun.build({
  entrypoints: ['./worker.mjs'],
  compile: { outfile: './dist/affine-opencode-worker' },
  plugins: [
    {
      name: 'omit-terminal-binary',
      setup(build) {
        build.onResolve({ filter: /^@opencode\/pty$/ }, () => ({
          path: 'disabled',
          namespace: 'terminal',
        }));
        build.onLoad({ filter: /.*/, namespace: 'terminal' }, () => ({
          contents: 'export const binaryPath = undefined;',
          loader: 'js',
        }));
      },
    },
  ],
});
if (!result.success)
  throw new AggregateError(result.logs, 'OpenCode worker build failed');
