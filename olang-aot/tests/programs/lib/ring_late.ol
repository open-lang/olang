// Imports its importer, but only when called: no ring while loading.
share use rebinds { two }
use ring_late_user { call }
share fn start() = call()
share fn base() = 7
