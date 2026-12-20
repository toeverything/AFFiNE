export function configure(host) {
  const key = host.modules['@toeverything/infra'].createIdentifier(
    'org.example.matrix.test'
  );
  host.framework.configure(framework => framework.override(key, 0));
  host.framework.configure(() => {
    window.attemptedRollback = true;
    throw new Error('Failed after overriding the service');
  });
}
