base-Person-name = { $firstName } { $lastName }
base-Person-description = Person
base-Company-name = { $name }
base-Company-description = Gesellschaft
base-Group-name = Gruppe { $name }
base-Group-description = Gruppe von Rechteträgern
base-PersonAccount-name = Zugang { $login }
base-PersonAccount-description = Zugang einer Person
base-AgentAccount-name = Agent { $login }
base-AgentAccount-description = Zugang eines Agenten
base-DroneAccount-name = Drohne { $login }
base-DroneAccount-description = Zugang einer Drohne
base-GroupMembership-name = Gruppenzugehörigkeit
base-GroupMembership-description = Zugehörigkeit zu einer Gruppe
base-Room-name = Raum { $name }
base-Room-description = Raum
base-Folder-name = { $name }
base-Folder-description = Mappe
base-PersonSettings-name = Einstellungen
base-PersonSettings-description = Einstellungen einer Person für ein Modul
base-ModuleConfig-name = Konfiguration
base-ModuleConfig-description = Konfiguration eines Moduls im Mandanten
base-SavedDocument-name = Aufbewahrtes Dokument
base-SavedDocument-description = Inhalt eines abgelehnten Speicherns, für die Person aufbewahrt
base-SaveConflict-name = Konflikt: { $originalName }
base-SaveConflict-description = Konflikt: ein Speichern, das sein Dokument nicht erreicht hat, für die Person aufbewahrt
base-SaveConflict-reason-unreadable = Das Dokument ist weg oder darf nicht mehr gelesen werden
base-SaveConflict-reason-denied = Das Recht, das Dokument zu schreiben, ist weg
base-SaveConflict-reason-frozen = Das Dokument ist eingefroren; es darf nur angesehen werden
base-SaveConflict-reason-lock_lost = Das Office hielt das Dokument nicht mehr: jemand anderes hat es gesperrt, oder die Bearbeitung war beendet
base-SaveConflict-reason-outdated = Das Dokument hat sich geändert, seit das Office es geöffnet hat
base-SaveConflict-reason-hook = Ein Modul hat das Speichern abgelehnt

## Default views (descriptions in Markdown; values are inserted as text)
base-Person--view-description = Person { $firstName } **{ $lastName }**
base-Company--view-description = Gesellschaft **{ $name }**
base-Group--view-description = Gruppe von Rechteträgern **{ $name }**
base-PersonAccount--view-description = Zugang einer Person
base-AgentAccount--view-description = Zugang eines Agenten
base-DroneAccount--view-description = Zugang einer Drohne
base-GroupMembership--view-description = Zugehörigkeit zu einer Gruppe
base-Room--view-description = Raum **{ $name }**
base-Folder--view-description = Mappe **{ $name }**

## Built-in views
base--label-_id = Nach Kennung
base--label-_type = Nach Typ


## Pages of the frame
base-page-devices = Geräte
base-page-invite-agent = Agent einladen
base-page-modules = Module
base-page-drones = Drohnen
base-page-save-conflicts = Konflikte
