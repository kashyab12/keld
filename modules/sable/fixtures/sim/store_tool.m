// Persistent stores, as apps use them: SQLite directly (rollback journal and
// WAL), then Core Data over SQLite. Prints results only (no paths, times or
// ids), so the output is the same on the real Simulator and under Sable.
#import <CoreData/CoreData.h>
#import <Foundation/Foundation.h>
#include <sqlite3.h>
#include <sys/stat.h>

static NSString *dir;

static void sqlite_run(const char *mode) {
  NSString *path = [dir stringByAppendingPathComponent:[NSString stringWithFormat:@"probe-%s.sqlite", mode]];
  sqlite3 *db = NULL;
  int rc = sqlite3_open_v2(path.fileSystemRepresentation, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, NULL);
  printf("sqlite %s: open=%d", mode, rc);
  char sql[128];
  snprintf(sql, sizeof sql, "PRAGMA journal_mode=%s;", mode);
  sqlite3_stmt *st = NULL;
  rc = sqlite3_prepare_v2(db, sql, -1, &st, NULL);
  const char *jm = "";
  if (rc == SQLITE_OK && sqlite3_step(st) == SQLITE_ROW) jm = (const char *)sqlite3_column_text(st, 0);
  printf(" journal=%s", jm ? jm : "");
  sqlite3_finalize(st);
  rc = sqlite3_exec(db, "CREATE TABLE t(k INTEGER PRIMARY KEY, v TEXT);", NULL, NULL, NULL);
  printf(" create=%d", rc);
  rc = sqlite3_exec(db, "BEGIN; INSERT INTO t(v) VALUES('a'); INSERT INTO t(v) VALUES('b'); COMMIT;", NULL, NULL, NULL);
  printf(" insert=%d", rc);
  sqlite3_close(db);
  db = NULL;
  rc = sqlite3_open_v2(path.fileSystemRepresentation, &db, SQLITE_OPEN_READWRITE, NULL);
  int n = -1;
  if (sqlite3_prepare_v2(db, "SELECT count(*), group_concat(v) FROM t;", -1, &st, NULL) == SQLITE_OK &&
      sqlite3_step(st) == SQLITE_ROW) {
    n = sqlite3_column_int(st, 0);
    printf(" reopen=%d rows=%d values=%s", rc, n, sqlite3_column_text(st, 1));
  } else {
    printf(" reopen=%d select-error=%s", rc, sqlite3_errmsg(db));
  }
  sqlite3_finalize(st);
  rc = sqlite3_exec(db, "PRAGMA integrity_check;", NULL, NULL, NULL);
  printf(" integrity=%d close=%d\n", rc, sqlite3_close(db));
}

static NSManagedObjectModel *model(void) {
  NSEntityDescription *e = [[NSEntityDescription alloc] init];
  e.name = @"Note";
  e.managedObjectClassName = @"NSManagedObject";
  NSAttributeDescription *title = [[NSAttributeDescription alloc] init];
  title.name = @"title";
  title.attributeType = NSStringAttributeType;
  NSAttributeDescription *rank = [[NSAttributeDescription alloc] init];
  rank.name = @"rank";
  rank.attributeType = NSInteger64AttributeType;
  e.properties = @[ title, rank ];
  NSManagedObjectModel *m = [[NSManagedObjectModel alloc] init];
  m.entities = @[ e ];
  return m;
}

static void coredata_run(void) {
  NSURL *url = [NSURL fileURLWithPath:[dir stringByAppendingPathComponent:@"notes.store"]];
  for (int pass = 0; pass < 2; pass++) {
    NSPersistentContainer *c = [NSPersistentContainer persistentContainerWithName:@"Notes" managedObjectModel:model()];
    NSPersistentStoreDescription *d = [NSPersistentStoreDescription persistentStoreDescriptionWithURL:url];
    d.shouldAddStoreAsynchronously = NO;
    c.persistentStoreDescriptions = @[ d ];
    __block NSError *loadError = nil;
    [c loadPersistentStoresWithCompletionHandler:^(NSPersistentStoreDescription *desc, NSError *err) {
      loadError = err;
    }];
    printf("coredata pass %d: load=%s", pass, loadError ? [loadError.description UTF8String] : "ok");
    if (loadError) {
      printf("\n");
      return;
    }
    NSManagedObjectContext *ctx = c.viewContext;
    if (pass == 0) {
      for (int i = 0; i < 3; i++) {
        NSManagedObject *o = [NSEntityDescription insertNewObjectForEntityForName:@"Note" inManagedObjectContext:ctx];
        [o setValue:[NSString stringWithFormat:@"note %d", i] forKey:@"title"];
        [o setValue:@(i) forKey:@"rank"];
      }
      NSError *err = nil;
      printf(" save=%s", [ctx save:&err] ? "ok" : [err.description UTF8String]);
    }
    NSFetchRequest *fr = [NSFetchRequest fetchRequestWithEntityName:@"Note"];
    fr.sortDescriptors = @[ [NSSortDescriptor sortDescriptorWithKey:@"rank" ascending:YES] ];
    NSError *err = nil;
    NSArray *rows = [ctx executeFetchRequest:fr error:&err];
    printf(" fetched=%lu", (unsigned long)rows.count);
    for (NSManagedObject *o in rows) printf(" [%s]", [[o valueForKey:@"title"] UTF8String]);
    printf("\n");
  }
  NSNumber *size = nil;
  [url getResourceValue:&size forKey:NSURLFileSizeKey error:NULL];
  struct stat sb;
  const char *p = url.fileSystemRepresentation;
  char wal[1024], shm[1024];
  snprintf(wal, sizeof wal, "%s-wal", p);
  snprintf(shm, sizeof shm, "%s-shm", p);
  NSDictionary *rv = [url resourceValuesForKeys:@[ NSURLNameKey, NSURLIsDirectoryKey, NSURLIsRegularFileKey,
                                                   NSURLFileSizeKey, NSURLTotalFileSizeKey ]
                                          error:NULL];
  NSDictionary *dv = [url.URLByDeletingLastPathComponent resourceValuesForKeys:@[ NSURLIsDirectoryKey, NSURLFileSizeKey ]
                                                                         error:NULL];
  printf("resource: name=%s dir=%d regular=%d size>0=%d total>0=%d parent-dir=%d\n", [rv[NSURLNameKey] UTF8String],
         [rv[NSURLIsDirectoryKey] boolValue], [rv[NSURLIsRegularFileKey] boolValue],
         [rv[NSURLFileSizeKey] longLongValue] > 0, [rv[NSURLTotalFileSizeKey] longLongValue] > 0,
         [dv[NSURLIsDirectoryKey] boolValue]);
  printf("coredata store non-empty=%d stat-non-empty=%d wal=%d shm=%d\n", size.longLongValue > 0,
         stat(p, &sb) == 0 && sb.st_size > 0, stat(wal, &sb) == 0, stat(shm, &sb) == 0);
}

int main(void) {
  @autoreleasepool {
    setvbuf(stdout, NULL, _IOLBF, 0);
    dir = [NSTemporaryDirectory() stringByAppendingPathComponent:[NSString stringWithFormat:@"store-tool-%d", getpid()]];
    [[NSFileManager defaultManager] createDirectoryAtPath:dir withIntermediateDirectories:YES attributes:nil error:NULL];
    printf("sqlite version ok=%d threadsafe=%d\n", sqlite3_libversion_number() > 3000000, sqlite3_threadsafe() != 0);
    sqlite_run("delete");
    sqlite_run("wal");
    coredata_run();
    // Core Data searches localized bundle resources for migration mappings.
    NSBundle *cf = [NSBundle bundleWithPath:@"/System/Library/Frameworks/CoreFoundation.framework"];
    printf("migration resources: CoreFoundation bundle=%d localizations=%d\n",
           [cf.bundleIdentifier isEqualToString:@"com.apple.CoreFoundation"], cf.localizations.count > 0);
    [[NSFileManager defaultManager] removeItemAtPath:dir error:NULL];
  }
  return 0;
}
