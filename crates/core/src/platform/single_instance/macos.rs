use super::Instance;

/// LaunchServices already routes Finder launches to the running app, so an
/// explicit channel would only duplicate the system behaviour.
pub fn acquire(_args: &[String]) -> Instance {
    Instance::Disabled
}
