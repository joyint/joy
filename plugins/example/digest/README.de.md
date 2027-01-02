Digest zeigt die offenen Items eines Joy-Projekts und schickt ihre Titel an einen Server von dir. Es liest das Projekt nur und ändert nichts darin.

![Die offenen Items im Terminal](images/show.png)

## Erste Schritte

1. Nenne deinen Server: `joy digest config set server https://digest.example.com`.
2. Melde dich mit einem Access-Token dieses Servers an: `joy digest login`. Joy verwahrt den Token im Schlüsselbund deines Systems.
3. Schicke die offenen Items ab: `joy digest send`.

`joy digest show` braucht keinen Server.

## Befehle

| Befehl | Was er tut |
|--------|------------|
| `show` | Listet die offenen Items auf; `--type bug` nur die Bugs |
| `login` | Fragt nach dem Access-Token und speichert ihn |
| `logout` | Entfernt den Access-Token |
| `send` | Schickt die Titel aller offenen Items ab |

Ein Item gilt als offen, bis es geschlossen oder zurückgestellt ist.

## Einstellungen

| Einstellung | Bedeutung |
|-------------|-----------|
| `server` | Die https-Adresse, die die Übersicht bekommt |
| `limit` | Wie viele Items `show` auflistet, 10 ohne eigenen Wert |

## Was der Server bekommt

Einen `POST` an `<server>/digest` mit dem Token als Bearer-Token und den Titeln als JSON:

```json
{ "open": ["Add a recipe", "Login fails on empty password"] }
```
