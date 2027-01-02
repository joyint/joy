Melde dich bei GitHub an, sieh deine Repositories und veröffentliche Releases. Funktioniert mit github.com und mit deinem eigenen GitHub Enterprise Server.

## Einstellungen

Für die öffentlichen Server brauchst du keine davon. Setze sie mit `joy github config set <EINSTELLUNG> <WERT> --server <ADRESSE>`; sie gelten für dich auf diesem Rechner und brauchen kein Projekt.

| Einstellung | Bedeutung | Art |
|---|---|---|
| `client-id` | Die Client-ID der Joy-App auf deinem eigenen Server. Nur für einen eigenen Server nötig, um dich im Browser anzumelden. | global, je Server |
| `client-secret` | Das Client-Secret dieser App, wenn der Server eins verlangt. Wird beim Setzen abgefragt und nie angezeigt. | global, je Server |
| `scopes` | Der Zugriff, den die Anmeldung anfordert, wenn du etwas anderes als den Standard willst. Nur für einen eigenen Server nötig. | global, je Server |
| `api-address` | Die Adresse der API des Servers, wenn sie nicht dort liegt, wo Joy sucht. Nur für einen eigenen Server nötig. | global, je Server |
| `authorize-address` | Die Adresse, unter der du die Anmeldung bestätigst, wenn sie nicht dort liegt, wo Joy sucht. Nur für einen eigenen Server nötig. | global, je Server |
| `token-address` | Die Adresse, unter der Joy nach deiner Bestätigung das Token holt, wenn sie nicht dort liegt, wo Joy sucht. Nur für einen eigenen Server nötig. | global, je Server |
| `device-address` | Die Adresse, unter der ein Code zum Eintippen angefordert wird, wenn sie nicht dort liegt, wo Joy sucht. Nur für einen eigenen Server nötig. | global, je Server |
