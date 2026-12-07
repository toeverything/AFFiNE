import { uint8ArrayToBase64 } from '@affine/core/modules/workspace-engine/utils/base64';
import { registerPlugin } from '@capacitor/core';

/**
 * Saves files through the platform UI: the share sheet on iOS (which offers
 * "Save to Files") and the system "Save as" dialog on Android. The file is
 * staged in chunks so a large attachment never crosses the bridge as a
 * single string.
 */
export interface FileSaverPlugin {
  /** Creates an empty staged file and returns its id. */
  begin(options: { name: string; mimeType: string }): Promise<{ id: string }>;
  /** Appends a base64-encoded chunk to the staged file. */
  append(options: { id: string; data: string }): Promise<void>;
  /**
   * Shows the platform UI for the staged file and deletes it afterwards.
   * `saved` is false when the user dismissed the UI.
   */
  save(options: { id: string }): Promise<{ saved: boolean }>;
  /** Deletes a staged file that will not be saved. Unknown ids are ignored. */
  discard(options: { id: string }): Promise<void>;
}

// 2 MiB of bytes per bridge call (about 2.7 MB of base64).
export const FILE_SAVER_CHUNK_SIZE = 2 * 1024 * 1024;

export const FileSaver = registerPlugin<FileSaverPlugin>('FileSaver');

export async function saveBlobWithFileSaver(
  plugin: FileSaverPlugin,
  blob: Blob,
  name: string
): Promise<void> {
  const { id } = await plugin.begin({
    name,
    mimeType: blob.type || 'application/octet-stream',
  });

  try {
    for (let offset = 0; offset < blob.size; offset += FILE_SAVER_CHUNK_SIZE) {
      const chunk = blob.slice(offset, offset + FILE_SAVER_CHUNK_SIZE);
      const data = await uint8ArrayToBase64(
        new Uint8Array(await chunk.arrayBuffer())
      );
      await plugin.append({ id, data });
    }
    await plugin.save({ id });
  } catch (error) {
    // The native side deletes the file once `save` settles; this covers
    // the calls that never got that far.
    await plugin.discard({ id }).catch(console.error);
    throw error;
  }
}
