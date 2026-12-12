# Connector account interface

The native Host's registered connector accounts appear under Settings → Plugins → Connector accounts. Each account shows its owning package, current status and the operations its connector advertises. The tab appears after the local Host reports at least one account.

One account subscription follows complete snapshots for the lifetime of the local browser plugin, including while Settings is hidden. It discovers added accounts and withdraws removed accounts across open windows. Interrupted streams reconnect with delays from 500 ms to five seconds while retaining the latest snapshot. Hosts without the watch route use visibility polling, refreshing active operations each second and idle accounts every five seconds. Opening the tab checks each unchecked account once. The operation controls wait for Host acknowledgement and retain the displayed account after a failed request. Cancel addresses the operation ID displayed by the Host. An offered HTTPS sign-in link is available in the page that started the operation and opens after the user clicks it. Disconnect asks for confirmation.

WeCom accounts display their bound bot ID and the Host's preparation, authorization and checking stages. Replacing a bot asks for confirmation before starting the operation, because the vendor CLI shares that binding with the user's terminal.

Feishu accounts show the linked application ID and the verified account name. Their status distinguishes a missing installation, an unlinked application, a signed-out account and an unverified account. Linking an application and signing out use the Host's operation list, with confirmation when the operation replaces an application or signs out.

MCP account entries use their configured server name and expose the Host's Connect, Reconnect, Retry and Sign out actions. Their sign-in offer uses the same operation ownership and cancellation rules as CLI accounts. The desktop page opens an accepted offer through its existing system-browser bridge. MCP offers may use literal loopback HTTP for a local issuer, and remote issuer offers require HTTPS. The browser displays a fixed retry message if the system-browser handoff fails.

An MCP account that requires renewed authorization shows **Reconnect required** with guidance for additional permissions, rejected or expired authorization, or changed connection settings. The Host supplies the corresponding Grant additional access or Reconnect action. An earlier successful operation stays hidden while renewal is required. Failed or cancelled attempts remain visible. Active attempts continue to show their current operation stage.

The interface renders credential-free account views. Command output and Host error details stay outside its presentation. Account lifecycle and credential storage belong to the registered connector and native Host.

## Model Experience

### Account controls

#### What the model sees

The `settings.plugins.tab` contribution supplies account controls. The Host owns model context for registered CLI paths.

#### Token effect

Opening and using account controls adds zero model tokens.

#### KV Cache effect

Account controls leave the model request prefix unchanged.

## Known Limitations and Deferred Work

- The tab requires a local native Host connection.
- If the account watch route returns HTTP 404, 405 or 501, the next refresh or reload discovers later changes. HTTP 401 or 403 stops automatic requests and displays the connection error until a refresh or reload.
