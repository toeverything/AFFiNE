import ava from 'ava';

import { isRefererAllowed, normalizeAllowedOrigin } from '../utils';

const test = ava;

const allowed = [
  'https://app.affine.local',
  'assets://.',
  'capacitor://localhost',
  'file://',
];

test('allows a referer on an http(s) origin from the list', t => {
  t.true(isRefererAllowed('https://app.affine.local/workspace/1', allowed));
  t.false(isRefererAllowed('https://other.example/workspace/1', allowed));
});

test('allows a referer on a custom-scheme client origin from the list', t => {
  // URL.origin is "null" for these, so they need the serialized form
  t.true(isRefererAllowed('assets://./', allowed));
  t.true(isRefererAllowed('assets://./index.html', allowed));
  t.true(isRefererAllowed('capacitor://localhost/', allowed));
  t.true(isRefererAllowed('file:///app/index.html', allowed));
});

test('rejects a custom-scheme referer that is not in the list', t => {
  t.false(isRefererAllowed('assets://another-host/', allowed));
  t.false(isRefererAllowed('capacitor://evil.example/', allowed));
  t.false(isRefererAllowed('not a url', allowed));
});

test('normalizes configured allowed origins across http(s), IP, bare host, and custom schemes', t => {
  t.is(
    normalizeAllowedOrigin('https://app.affine.local/workspace/1'),
    'https://app.affine.local'
  );
  t.is(
    normalizeAllowedOrigin('http://192.168.1.50:3010/path'),
    'http://192.168.1.50:3010'
  );
  t.is(normalizeAllowedOrigin('localhost'), 'http://localhost');
  t.is(normalizeAllowedOrigin('assets://.'), 'assets://.');
  t.is(normalizeAllowedOrigin('assets://./index.html'), 'assets://.');
  t.is(
    normalizeAllowedOrigin('capacitor://localhost/page'),
    'capacitor://localhost'
  );
  t.is(normalizeAllowedOrigin('file:///app/index.html'), 'file://');
  t.is(normalizeAllowedOrigin('javascript://evil.example'), null);
  t.is(normalizeAllowedOrigin('data:text/html,hi'), null);
  t.is(normalizeAllowedOrigin('   '), null);
});
