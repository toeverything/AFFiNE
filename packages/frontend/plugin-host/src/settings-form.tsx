import { useState } from 'react';

import type { Host } from './host';
import type { Json } from './json';
import { notify } from './ui';

type Field = {
  type: string;
  title?: string;
  description?: string;
  enum?: Json[];
};

function SettingField({
  field,
  value,
  onChange,
}: {
  field: Field;
  value: Json | undefined;
  onChange: (value: Json) => void;
}) {
  if (field.enum) {
    return (
      <select
        value={JSON.stringify(value) ?? ''}
        onChange={event => onChange(JSON.parse(event.target.value))}
      >
        <option value="" disabled>
          Choose a value
        </option>
        {field.enum.map(v => (
          <option key={JSON.stringify(v)} value={JSON.stringify(v)}>
            {String(v)}
          </option>
        ))}
      </select>
    );
  }
  switch (field.type) {
    case 'array':
    case 'object':
      return (
        <textarea
          defaultValue={JSON.stringify(value, null, 2)}
          onChange={event => {
            try {
              onChange(JSON.parse(event.target.value));
              event.target.setCustomValidity('');
            } catch {
              event.target.setCustomValidity('Enter valid JSON');
            }
          }}
        />
      );
    case 'boolean':
      return (
        <input
          type="checkbox"
          checked={!!value}
          onChange={event => onChange(event.target.checked)}
        />
      );
    case 'number':
    case 'integer':
      return (
        <input
          type="number"
          step={field.type === 'integer' ? 1 : 'any'}
          value={String(value ?? '')}
          onChange={event => onChange(event.target.valueAsNumber)}
        />
      );
    default:
      return (
        <textarea
          value={String(value ?? '')}
          onChange={event => onChange(event.target.value)}
        />
      );
  }
}

export function SettingsForm({
  runtime,
  id,
  schema,
}: {
  runtime: Host;
  id: string;
  schema: Record<string, unknown>;
}) {
  const [workspace, setWorkspace] = useState(false);
  const [values, setValues] = useState(() => runtime.settings(id));

  const fields = (schema.properties ?? {}) as Record<string, Field>;
  return (
    <form
      onSubmit={event => {
        event.preventDefault();
        try {
          runtime.save(id, values, workspace);
          notify('Settings saved');
        } catch (err) {
          notify(String(err));
        }
      }}
    >
      {runtime.binding.current &&
        runtime.entries
          .get(id)
          ?.manifest.capabilities.includes('workspace.write') && (
          <label>
            <input
              type="checkbox"
              checked={workspace}
              onChange={() => {
                setWorkspace(!workspace);
                setValues(runtime.settings(id, !workspace));
              }}
            />
            Workspace settings (shared)
          </label>
        )}

      {Object.entries(fields).map(([key, field]) => (
        <label key={key} style={{ display: 'grid', gap: 4, margin: '12px 0' }}>
          {field.title ?? key}
          <SettingField
            key={String(workspace)}
            field={field}
            value={values[key]}
            onChange={value =>
              setValues(previous => ({ ...previous, [key]: value }))
            }
          />
          <small>{field.description}</small>
        </label>
      ))}
      <button type="submit">Save settings</button>
    </form>
  );
}
