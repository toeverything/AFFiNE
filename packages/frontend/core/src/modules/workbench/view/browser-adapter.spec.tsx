/**
 * @vitest-environment happy-dom
 */
import { Framework, LiveData } from '@toeverything/infra';
import { useLayoutEffect } from 'react';
import { createRoot } from 'react-dom/client';
import { createMemoryRouter, RouterProvider } from 'react-router-dom';
import { expect, test, vi } from 'vitest';

import { createNavigableHistory } from '../../../utils/navigable-history';
import { useBindWorkbenchToBrowserRouter } from './browser-adapter';
import { ViewRoot } from './view-root';

test('keeps the location that a page redirects to', async () => {
  const history = createNavigableHistory({ initialEntries: ['/all'] });
  const location$ = new LiveData(history.location);
  history.listen(({ location }) => location$.next(location));
  const scope = { framework: new Framework().provider() };
  const view = { history, location$, scope };
  const workbench = { activeView$: new LiveData(view) };

  const Journals = () => {
    useLayoutEffect(() => history.replace('/doc'), []);
    return null;
  };
  const routes = [
    { path: '/journals', element: <Journals /> },
    { path: '/doc', element: 'doc' },
    { path: '*', element: 'all' },
  ];
  const App = () => {
    useBindWorkbenchToBrowserRouter(workbench as never, '/workspace');
    return <ViewRoot view={view as never} routes={routes} />;
  };
  const router = createMemoryRouter(
    [{ path: '/workspace/*', element: <App /> }],
    { initialEntries: ['/workspace/all'] }
  );
  const root = document.createElement('div');
  createRoot(root).render(<RouterProvider router={router} />);
  await vi.waitFor(() => expect(root.textContent).toBe('all'));

  history.push('/journals');
  await vi.waitFor(() => expect(root.textContent).toBe('doc'));
  expect(router.state.location.pathname).toBe('/workspace/doc');
});
