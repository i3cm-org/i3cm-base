base-Person-name = { $firstName } { $lastName }
base-Person-description = Person
base-Company-name = { $name }
base-Company-description = Company
base-Group-name = Group { $name }
base-Group-description = Group of rights carriers
base-PersonAccount-name = Login { $login }
base-PersonAccount-description = Login of a person
base-AgentAccount-name = Agent { $login }
base-AgentAccount-description = Login of an agent
base-DroneAccount-name = Drone { $login }
base-DroneAccount-description = Login of a drone
base-GroupMembership-name = Group membership
base-GroupMembership-description = Membership in a group
base-Room-name = Room { $name }
base-Room-description = Room
base-Folder-name = { $name }
base-Folder-description = Folder
base-PersonSettings-name = Settings
base-PersonSettings-description = Settings of a person for a module
base-ModuleConfig-name = Configuration
base-ModuleConfig-description = Configuration of a module in the tenant
base-SavedDocument-name = Kept document
base-SavedDocument-description = Content of a refused save, kept for the person
base-SaveConflict-name = Conflict: { $originalName }
base-SaveConflict-description = Conflict: a save that did not reach its document, kept for the person
base-SaveConflict-reason-unreadable = The document is gone or may no longer be read
base-SaveConflict-reason-denied = The right to write the document is gone
base-SaveConflict-reason-frozen = The document is frozen; it may only be viewed
base-SaveConflict-reason-lock_lost = The office no longer held the document: someone else locked it, or the edit session had ended
base-SaveConflict-reason-outdated = The document changed since the office opened it
base-SaveConflict-reason-hook = A module refused the save

## Default views (descriptions in Markdown; values are inserted as text)
base-Person--view-description = Person { $firstName } **{ $lastName }**
base-Company--view-description = Company **{ $name }**
base-Group--view-description = Group of rights carriers **{ $name }**
base-PersonAccount--view-description = Login of a person
base-AgentAccount--view-description = Login of an agent
base-DroneAccount--view-description = Login of a drone
base-GroupMembership--view-description = Membership in a group
base-Room--view-description = Room **{ $name }**
base-Folder--view-description = Folder **{ $name }**

## Built-in views
base--label-_id = By id
base--label-_type = By type


## Pages of the frame
base-page-devices = Devices
base-page-invite-agent = Invite an agent
base-page-modules = Modules
base-page-drones = Drones
base-page-save-conflicts = Conflicts
