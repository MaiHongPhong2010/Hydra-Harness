# DeepSeek chat import interface

General settings includes an Import DeepSeek chats row for the native Host. Opening the row reads the Host's limits and offers a ZIP file and target workspace. The current Session's workspace is selected when available.

The dialog validates the file type and upload size before sending the archive. Served browser pages show measured ZIP upload progress. A page-supplied transport starts progress when the Host reads the archive. Both show import progress and the acknowledged result, including failed conversations and older conversations omitted by the configured limit. Closing the dialog cancels its request. Session listings refresh after success, failure and cancellation so partially imported conversations become available.

When the Host supports account export, the dialog also offers From account. The Host uses its signed-in DeepSeek account and reports export, download and import phases. A reused export result displays the earlier export time.

Import runs once. Repeating an import can create duplicate conversations. File-selection failures retain the previous accepted archive.

## Model Experience

### Imported conversations

#### What the model sees

The interface sends an archive to the Host. The Host owns conversion into durable Session messages. The `settings.general.data.item` contribution supplies no model messages or tools.

#### Token effect

Opening the dialog adds zero model tokens. Imported Session content determines subsequent requests.

#### KV Cache effect

Dialog state leaves model request prefixes unchanged.

## Known Limitations and Deferred Work

- The native import paths require a loopback Host. Sign-in remains in Settings → Accounts. The directory Add workspace action uses the Host's native picker.
