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
