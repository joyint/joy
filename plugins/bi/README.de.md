Berichte über die Milestones, das Tempo und die offene Arbeit eines Joy-Projekts. Joy BI liest das Projekt nur: Es ändert nichts, kontaktiert keinen Server und hat keine Einstellungen.

## Befehle

| Befehl | Was er zeigt |
|--------|--------------|
| `joy bi report` | Das Projekt in den letzten 8 Wochen: die Kennzahlen unten, erledigte Items pro Woche, offene Items nach Status, Fortschritt der Milestones |
| `joy bi milestone <ID>` | Einen Milestone: die Kennzahlen unten, sein voraussichtliches Ende, Burndown, offene Items nach Status, Erledigtes nach Typ, erledigte Items im Zeitverlauf |
| `joy bi velocity <WINDOW>` | Erledigte Items in einem Zeitraum, verglichen mit dem Zeitraum davor |
| `joy bi group <FIELD>` | Offene Items, gezählt nach einem Feld |

Ein Zeitraum ist eine Zahl von 1 bis 120 und `h`, `d`, `w` oder `m` für Stunden, Tage, Wochen oder Monate, zum Beispiel `48h`, `30d`, `2w` oder `3m`.

Ein Feld ist `status`, `type`, `priority`, `assignee`, `milestone` oder `tag`. Ein Item mit mehreren zugewiesenen Personen oder Tags zählt bei jeder und jedem davon einmal.

## Die Kennzahlen

Die Berichte selbst sind auf Englisch.

| Kennzahl | Wie sie gezählt wird |
|----------|----------------------|
| Remaining | Alle Items, die nicht geschlossen sind, auch zurückgestellte |
| In review | Items, die auf Freigabe warten |
| Cycle time | Durchschnittliche Tage vom ersten Mal in Arbeit bis zum Schließen, für Items, die in den letzten 4 Wochen geschlossen wurden |
| Done per week | Durchschnitt der letzten 4 Wochen, verglichen mit den 4 Wochen davor |
| Likely done | Wann die offenen Items eines Milestones geschlossen sind, wenn das Tempo der letzten 4 Wochen bleibt |

Der Burndown zeigt die offenen Items im Zeitverlauf. Hat der Milestone ein Zieldatum, kommt eine Ideallinie bis zu diesem Datum dazu.

Joy BI nimmt die Zeiten aus dem Log des Projekts. Ein Item, das ohne Eintrag dort geschlossen wurde, zählt als erledigt, erscheint aber in keinem Zeitraum.
