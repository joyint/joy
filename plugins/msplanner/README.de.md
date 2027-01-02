Hält die Items eines Joy-Projekts und die Aufgaben eines Planner-Plans gleich, in beide Richtungen. Synchronisiert wird nur, was Joy kennt; alles andere in Planner bleibt, wie es ist.

**Noch nicht erprobt:** Bisher hat niemand dieses Plugin mit dem echten Microsoft Planner benutzt. Anmeldung und Synchronisierung funktionieren vielleicht nicht so, wie es hier steht.

## Erste Schritte

In der App findest du Einstellungen, Befehle und Zustand auf der Seite des Plugins im Projekt. Auf der Kommandozeile:

1. Ein Projektmanager fügt das Plugin zum Projekt hinzu: `joy plugins enable msplanner`.
2. MS Planner braucht eine Client-ID, den Namen eines bei Microsoft registrierten Programms; es bringt keine mit. Auf einer Plattform trägt ein Administrator sie ein. Auf einem Computer setzt du sie selbst: `joy msplanner config set client-id <CLIENT_ID>`.
3. Melde dich mit deinem Microsoft-Geschäftskonto an: `joy msplanner login`. Dafür öffnet sich dein Browser. Die Anmeldung gilt nur für dieses Projekt.
4. Ein Projektmanager kopiert in Planner den Link zum Plan und trägt ihn in Anführungszeichen ein: `joy msplanner config set plan "<LINK>"`. Die ID des Plans geht auch; bei einer ID, die du nicht siehst, nennt die Antwort deine Pläne.
5. Hat deine Firma MS Planner noch nicht freigegeben, haben die Seite des Plugins und `joy msplanner status` einen Text, den du an ihre IT weiterleitest. Bis zur Freigabe wird nichts synchronisiert, danach beginnt es von selbst.
6. `joy msplanner sync` synchronisiert sofort. Solange das Projekt in der App geöffnet ist, geschieht es von selbst.

Alle, die synchronisieren wollen, installieren das Plugin und melden sich an. Mehrere Personen können gleichzeitig synchronisieren.

Auf einem Computer muss der Browser dort laufen, wo Joy läuft. Auf einem Rechner ohne Browser kannst du dich nicht anmelden.

## Befehle

| Befehl | Was er tut |
|--------|------------|
| `login` | Öffnet die Anmeldeseite von Microsoft in deinem Browser und wartet auf dich |
| `login --all-rights` | Dasselbe, fragt aber alle Rechte auf einmal an, wenn deine Firma Mitarbeitern die Freigabe erlaubt |
| `logout` | Entfernt die Microsoft-Anmeldung dieses Projekts |
| `status` | Wer angemeldet ist, welcher Plan benutzt wird, wann zuletzt synchronisiert wurde, was im Weg steht und ob deine Firma freigegeben hat |
| `sync` | Synchronisiert sofort |

## Einstellungen

| Einstellung | Bedeutung | Art |
|-------------|-----------|-----|
| `client-id` | Die Client-ID des bei Microsoft registrierten Programms, eine für den ganzen Computer oder die ganze Plattform | global |
| `plan` | Der Link zum Plan, mit dem das Projekt synchronisiert wird, oder seine ID; für alle gleich | Projekt |
| `interval` | Minuten zwischen zwei Abfragen bei Planner, 5 ohne eigenen Wert | Projekt, eigener Wert |

Eine Änderung in Joy geht sofort an Planner. Planner meldet Änderungen nicht, deshalb wird im eingestellten Abstand danach gefragt.

## Zustand auf der Seite des Plugins

Das Plugin prüft seinen Zustand, wenn du seine Seite oder die Plugin-Liste des Projekts öffnest. Eine Synchronisierung beginnt dadurch nicht. Es sagt auf Englisch, dass du angemeldet bist, oder was fehlt:

- Die Client-ID oder der Plan ist nicht gesetzt.
- Du musst dich anmelden, weil niemand angemeldet ist, die Anmeldung abgelaufen ist, die Client-ID sich geändert hat oder das Konto zu einer anderen Firma gehört als der Plan.
- Deine Firma hat noch nicht freigegeben. Der Text für ihre IT steht zum Kopieren bereit.
- Es konnte nicht prüfen, zum Beispiel ohne Netz.

## Status

| Joy | an Planner | Planner | zurück an Joy |
|-----|------------|---------|---------------|
| new, open | Nicht begonnen | Nicht begonnen | das Item bleibt, wie es ist; war es schon weiter, ist es wieder open |
| in-progress, review | In Bearbeitung | In Bearbeitung | in-progress |
| closed | Abgeschlossen | Abgeschlossen | closed |
| deferred | Abgeschlossen | | |

## Priorität

| Joy | an Planner | Planner | zurück an Joy |
|-----|------------|---------|---------------|
| low | Niedrig | Niedrig | low |
| medium | Mittel | Mittel | medium |
| high | Wichtig | Wichtig | high |
| critical, extreme | Dringend | Dringend | critical; ein Item mit extreme bleibt extreme |

## Andere Felder

| Feld | an Planner | zurück an Joy |
|------|------------|---------------|
| Titel, Beschreibung | ja | ja |
| Milestone | der Bucket mit dem Titel des Milestones, `No milestone` für Items ohne Milestone | ja; ein Bucket mit anderem Namen sagt nichts über den Milestone, und die Aufgabe darf darin bleiben |
| zugewiesene Personen | ja, gefunden über ihre E-Mail-Adresse | ja; wer kein Mitglied ist, bleibt nur in Planner zugewiesen |
| ID, Typ, Abhängigkeiten | unter der Beschreibung, zur Information | nein |

Verschlüsselte Items werden nie synchronisiert. Wird ein Item verschlüsselt, nachdem es synchronisiert wurde, entfernt das Plugin Titel und Beschreibung aus den gemeinsamen Daten des Projekts und lässt die Aufgabe in Ruhe: **Der frühere Text steht weiter in Planner** und in der Historie des Git-Repositorys. `joy msplanner status` sagt, wie viele Items das betrifft. Lösche die Aufgabe in Planner, wenn der Text dort nicht bleiben darf. Wird das Item entschlüsselt, geht die Synchronisierung weiter, und Titel und Beschreibung aus Joy ersetzen die in Planner.

## Neu und gelöscht

- Jedes offene Item bekommt eine Aufgabe. Geschlossene und zurückgestellte Items bekommen keine, aber eine vorhandene Aufgabe wird aktuell gehalten.
- Aus einer Aufgabe, die in Planner entsteht, wird ein Item vom Typ Task. Das Plugin markiert die Aufgabe zuerst, damit von mehreren Personen nur eine das Item anlegt. Wird das unterbrochen, kann nach zehn Minuten jemand anderes übernehmen.
- Eine in Planner gelöschte Aufgabe löscht kein Item. Sie kommt zurück, wenn sich das Item ändert.
- Ein in Joy gelöschtes Item löscht keine Aufgabe.
- Synchronisieren zwei Computer ein neues Item fast im selben Moment, können zwei Aufgaben dafür entstehen. Die Synchronisierung sagt es, und du löschst eine davon.

## Wenn sich beide Seiten geändert haben

Joy führt Feld für Feld zusammen. Wurde dasselbe Feld auf beiden Seiten geändert, gilt die spätere Änderung. Planner sagt nicht, wann eine Aufgabe geändert wurde, deshalb gelten seine Änderungen als gerade eben gemacht.

Was das Projekt dem Plugin nicht erlaubt, zum Beispiel ein Item ohne die nötige Capability zu schließen, unterbleibt, und Planner wird auf den Stand des Projekts zurückgesetzt.

## Große Projekte

Eine große Synchronisierung läuft in Teilen. Jede Aufgabe wird gespeichert, sobald sie fertig ist, und der nächste Aufruf macht dahinter weiter. Bittet Microsoft zu warten, wartet das Plugin.

## Ausschalten

`joy plugins disable msplanner` nimmt das Plugin aus dem Projekt. In Planner wird nichts gelöscht, und es gibt keine letzte Synchronisierung.

## Berechtigungen bei Microsoft

| Berechtigung | Wofür |
|--------------|-------|
| `User.Read` | um zu sehen, wer sich angemeldet hat und für welche Firma |
| `offline_access` | damit du dich nicht jede Stunde anmelden musst |
| `Tasks.ReadWrite` | die Pläne und Aufgaben |
| `User.ReadBasic.All` | um Mitglieder über ihre E-Mail-Adresse zu finden |

Die Anmeldung fragt nach den ersten beiden. Die anderen beiden fragt das Plugin danach ohne dich an, und das gelingt, sobald deine Firma sie freigegeben hat. Das macht ein Administrator einmal für die ganze Firma, mit dem Link in dem Text aus `joy msplanner status`. Die Freigabe gilt für eine Client-ID: Nutzt eine Firma Joy auf einer Plattform und auf Computern, gibt sie zweimal frei.

Manche Firmen lassen Mitarbeiter solche Berechtigungen selbst freigeben. Dann genügt `joy msplanner login --all-rights`. In der Voreinstellung von Microsoft für neue Mandanten gehört `Tasks.ReadWrite` [nicht zu den Berechtigungen, die Mitarbeiter selbst freigeben dürfen](https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/manage-app-consent-policies).

Plan und Konto müssen zur selben Firma gehören. Jedes Projekt kann eine andere Firma und ein anderes Konto verwenden. Eine Anmeldung gehört zu der Client-ID, mit der sie gemacht wurde; ändert sich diese, melden sich alle neu an.

Nur Basic-Pläne lassen sich synchronisieren; Premium-Pläne bietet Microsoft anderen Programmen nicht an.

## Für Plattformbetreiber

Diese Felder sehen nur Administratoren, in der Administration der Plattform. MS Planner bringt keine Client-ID mit; die Plattform braucht also eine eigene Registrierung.

1. Kopiere die Rückkehradresse aus der Administration. Sie hat die Form `<Adresse der Plattform>/auth/msplanner/callback`.
2. Registriere das Programm bei Microsoft. Wähle im [Microsoft Entra Admin Center](https://entra.microsoft.com) **Entra ID > App registrations > New registration**. Wähle unter **Supported account types** den Eintrag **Multiple Entra ID tenants**, damit sich Personen aus jeder Firma anmelden können. Öffne danach unter **Manage** den Punkt **Authentication**, wähle **Add Redirect URI** und **Mobile and desktop applications** und trage die Rückkehradresse ein. Microsoft beschreibt [die Registrierung](https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-register-app) und [die Rückkehradresse](https://learn.microsoft.com/en-us/entra/identity-platform/how-to-add-redirect-uri).
3. Trage die Client-ID in der Administration ein. Microsoft zeigt sie als **Application (client) ID** in der **Overview** der Registrierung. Ist ein Client-Secret nötig? Nein.
4. Prüfe es, indem du dich in einem Projekt mit dem Plugin bei Microsoft anmeldest. Solange kein Administrator die Client-ID eingetragen hat, sagt das Plugin, dass sie fehlt. Fehlt die Freigabe deiner Firma, hat das Plugin den Text zum Weiterleiten.

Für einen Computer sind die Schritte dieselben, mit der Rückkehradresse `http://127.0.0.1`. Das Textfeld auf der Seite von Microsoft nimmt diese Adresse nicht an; sie muss [im Anwendungsmanifest eingetragen](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url#prefer-127001-over-localhost) werden.
