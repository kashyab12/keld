// SPDX-License-Identifier: MIT
// ARC object graph released only through compiler-generated .cxx_destruct.
#include "client.h"
Word graph_deaths;
@interface Node : NSObject {
@public
    Node *left;
    Node *right;
    id payload;
}
@end
@implementation Node
- (void)dealloc { graph_deaths++; }
@end
__attribute__((ns_returns_retained)) static Node *tree(Word depth) {
    Node *n = [Node new];
    if (depth > 1) {
        n->left = tree(depth - 1);
        n->right = tree(depth - 1);
    }
    n->payload = [NSObject new];
    return n;
}
// Builds a 15-node, depth-4 tree; the last strong reference dies on return.
Word graph_round(void) {
    Node *root = tree(4);
    (void)root;
    return 0;
}
