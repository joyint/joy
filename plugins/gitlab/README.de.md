Melde dich bei GitLab an und sieh deine Projekte. Funktioniert mit gitlab.com und mit deinem eigenen GitLab.

## Einstellungen

Für die öffentlichen Server brauchst du keine davon. Setze sie mit `joy gitlab config set <EINSTELLUNG> <WERT> --server <ADRESSE>`; sie gelten für dich auf diesem Rechner und brauchen kein Projekt.

| Einstellung | Bedeutung | Art |
|---|---|---|
| `client-id` | Die Client-ID der Joy-App auf deinem eigenen Server. Nur für einen eigenen Server nötig, um dich im Browser anzumelden. | global, je Server |
| `client-secret` | Das Client-Secret dieser App, wenn der Server eins verlangt. Wird beim Setzen abgefragt und nie angezeigt. | global, je Server |
| `scopes` | Der Zugriff, den die Anmeldung anfordert, wenn du etwas anderes als den Standard willst. Nur für einen eigenen Server nötig. | global, je Server |
| `api-address` | Die Adresse der API des Servers, wenn sie nicht dort liegt, wo Joy sucht. Nur für einen eigenen Server nötig. | global, je Server |
| `authorize-address` | Die Adresse, unter der du die Anmeldung bestätigst, wenn sie nicht dort liegt, wo Joy sucht. Nur für einen eigenen Server nötig. | global, je Server |
| `token-address` | Die Adresse, unter der Joy nach deiner Bestätigung das Token holt, wenn sie nicht dort liegt, wo Joy sucht. Nur für einen eigenen Server nötig. | global, je Server |
| `device-address` | Die Adresse, unter der ein Code zum Eintippen angefordert wird, wenn sie nicht dort liegt, wo Joy sucht. Nur für einen eigenen Server nötig. | global, je Server |

## Für Plattformbetreiber

Diese Felder sehen nur Administratoren, in der Administration der Plattform. Joys eigene Registrierung bei GitLab gehört Joy auf einem Rechner und wird auf einer Plattform nie benutzt; die Plattform braucht also eine eigene Registrierung.

1. Kopiere die Rückkehradresse aus der Administration. Sie hat die Form `<Adresse der Plattform>/auth/gitlab/callback`.
2. Registriere das Programm bei GitLab. Öffne **Preferences > Applications** des Kontos oder **Settings > Applications** der Gruppe, der das Programm gehören soll, und wähle **Add new application**. Trage die Rückkehradresse als Callback ein. Scopes: Setze `api` und `write_repository`. Zum reinen Lesen genügen `read_api` und `read_repository`.
3. Trage die Client-ID in der Administration ein. Ist ein Client-Secret nötig? Ja. Lass **Confidential** gesetzt; GitLab zeigt das Secret nach dem Speichern einmal an. Trage es dort ebenfalls ein.
4. Prüfe es, indem du dich auf der Plattform bei GitLab anmeldest. Solange das ein Administrator nicht getan hat, sagt die Anmeldung, dass ein Administrator sie erst einrichten muss.
