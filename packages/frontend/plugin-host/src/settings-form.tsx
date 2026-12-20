import { useI18n } from '@affine/i18n';
import { useState } from 'react';

import type { Host } from './host';
import type { Json } from './json';
import { notify } from './ui';

type Field = {
  type?: string | string[];
  title?: string;
  description?: string;
  enum?: Json[];
};

type Edit = { value: Json | undefined; text?: string };

function SettingField({
  field,
  required,
  value,
  text,
  onChange,
}: {
  field: Field;
  required: boolean;
  value: Json | undefined;
  text?: string;
  onChange: (value: Json | undefined, text?: string) => void;
}) {
  const t = useI18n();
  if (field.enum) {
    return (
      <select
        required={required}
        value={JSON.stringify(value) ?? ''}
        onChange={({ currentTarget }) =>
          onChange(
            currentTarget.value ? JSON.parse(currentTarget.value) : undefined
          )
        }
      >
        <option value="" disabled={required}>
          {t['com.affine.plugins.choose-value']()}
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
          required={required}
          step={field.type === 'integer' ? 1 : 'any'}
          value={String(value ?? '')}
          onChange={({ currentTarget }) =>
            onChange(
              currentTarget.value === ''
                ? undefined
                : currentTarget.valueAsNumber
            )
          }
        />
      );
    case 'string':
      return (
        <textarea
          value={String(value ?? '')}
          onChange={event => onChange(event.target.value)}
        />
      );
    default:
      // Use JSON for unions so null stays distinct from an empty string or false.
      return (
        <textarea
          required={required}
          value={text ?? JSON.stringify(value, null, 2) ?? ''}
          onChange={({ currentTarget }) => {
            // Keep the draft verbatim, including temporarily invalid JSON.
            const raw = currentTarget.value;
            try {
              onChange(
                raw.trim() || required ? JSON.parse(raw) : undefined,
                raw
              );
              currentTarget.setCustomValidity('');
            } catch {
              onChange(value, raw);
              currentTarget.setCustomValidity(
                t['com.affine.plugins.invalid-json']()
              );
            }
          }}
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
  const t = useI18n();
  const [workspace, setWorkspace] = useState(false);
  const [edits, setEdits] = useState<Record<string, Edit>>({});
  const fields = (schema.properties ?? {}) as Record<string, Field>;
  const required = Array.isArray(schema.required) ? schema.required : [];
  // Merge only fields edited in this form. A plugin or a synced peer may
  // have changed other settings between opening the form and pressing Save.
  function currentValues() {
    const values = runtime.settings(id, workspace);
    for (const key of required) {
      const field = fields[key];
      if (!field || field.enum || values[key] !== undefined) {
        continue;
      }
      if (field.type === 'boolean') {
        values[key] = false;
      } else if (field.type === 'string') {
        values[key] = '';
      }
    }
    for (const [key, { value }] of Object.entries(edits)) {
      if (value === undefined) {
        delete values[key];
      } else {
        values[key] = value;
      }
    }
    return values;
  }
  const values = currentValues();
  return (
    <form
      className="ext-settings-form"
      onSubmit={event => {
        event.preventDefault();
        try {
          runtime.save(id, currentValues(), workspace);
          setEdits({});
          notify(t['com.affine.plugins.settings-saved']());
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
                setEdits({});
              }}
            />
            {t['com.affine.plugins.workspace-settings']()}
          </label>
        )}

      {Object.entries(fields).map(([key, field]) => (
        <label key={key} style={{ display: 'grid', gap: 4, margin: '12px 0' }}>
          {field.title ?? key}
          <SettingField
            key={String(workspace)}
            field={field}
            required={required.includes(key)}
            value={values[key]}
            text={edits[key]?.text}
            onChange={(value, text) =>
              setEdits(previous => ({ ...previous, [key]: { value, text } }))
            }
          />
          <small>{field.description}</small>
        </label>
      ))}
      <button type="submit">{t['com.affine.plugins.save-settings']()}</button>
    </form>
  );
}
