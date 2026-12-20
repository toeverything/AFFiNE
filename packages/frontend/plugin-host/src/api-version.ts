import { major, satisfies } from 'semver';

type Adapter = { version: string; adapt: <T>(context: T) => T };

// v1 is the first published contract. When v2 ships, keep a v1 adapter
// here until v3. A wide range always receives the newest matching context.
export function apiVersions(current: Adapter, previous?: Adapter) {
  if (previous && major(previous.version) !== major(current.version) - 1) {
    throw new Error('Expected the immediately previous API major');
  }
  return (range: string) => {
    if (satisfies(current.version, range)) {
      return current;
    }
    if (previous && satisfies(previous.version, range)) {
      return previous;
    }
    return undefined;
  };
}
export const apiVersion = '1.2.0';
// Minor versions are additive. Preserve exact and tilde pins to older SDKs.
const releases = [apiVersion, '1.1.0', '1.0.0'].map(version =>
  apiVersions({ version, adapt: ctx => ctx })
);
export const resolveAPI = (range: string) =>
  releases.map(select => select(range)).find(Boolean);
