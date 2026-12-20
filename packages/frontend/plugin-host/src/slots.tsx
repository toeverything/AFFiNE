import { useEffect, useRef, useState } from 'react';

import { assertSynchronous, type Disposable, invoke } from './lifetime';
import { isEnabled, type SlotRegistration } from './plugin';
import { host, usePluginRevision } from './runtime';

function SlotMount({
  entry,
  props,
}: {
  entry: SlotRegistration;
  props: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [error, setError] = useState('');
  useEffect(() => {
    const el = ref.current;
    if (!el) {
      return;
    }
    let mount: Disposable | undefined;
    try {
      setError('');
      const mounted = entry.fn(el, JSON.parse(props));
      assertSynchronous(mounted, 'Slot mount');
      mount = mounted;
    } catch (err) {
      el.replaceChildren();
      setError(String(err));
    }
    return () => {
      invoke(() => mount?.dispose(), 'Plugin slot cleanup failed');
      el.replaceChildren();
    };
  }, [entry, props]);
  return (
    <>
      <div ref={ref} />
      {error && (
        <aside role="alert">
          {entry.owner.manifest.name}: {error}
        </aside>
      )}
    </>
  );
}

export function PluginSlot({
  id,
  owner,
  ...props
}: {
  id: string;
  owner?: string;
  [key: string]: unknown;
}) {
  const version = usePluginRevision();
  useEffect(() => {
    host?.fire('onSlot:' + id).catch(console.error);
  }, [id, version]);
  if (!host) {
    return null;
  }
  return (
    <>
      {[...host.slots].map(([key, entry]) =>
        (!owner || entry.owner.manifest.id === owner) &&
        entry.owner.manifest.contributes.slots.some(
          slot => slot.id === key && slot.slot === id
        ) ? (
          <SlotMount key={key} entry={entry} props={JSON.stringify(props)} />
        ) : null
      )}
    </>
  );
}

export function usePluginSlot(id: string) {
  usePluginRevision();
  return (
    !!host &&
    [...host.entries.values()].some(
      entry =>
        isEnabled(entry.status) &&
        entry.manifest.contributes.slots.some(s => s.slot === id)
    )
  );
}
