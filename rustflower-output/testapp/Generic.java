package testapp;

import java.io.Serializable;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Map.Entry;

public final class Generic<T extends Comparable<T> & Serializable> {
   private final Map<String, List<? extends T>> nested;
   public Generic(Map<String, List<? extends T>> nested) {
      this.nested = nested;
   }

   public <R extends T> String describe(List<R> values, T seed) {
      int total = values.size() + (seed != null ? 1 : 0);
      return "total=" + total;
   }

   public int sumAll() {
      int sum = 0;
      Iterator var2 = this.nested.values().iterator();
      while (var2.hasNext()) {
         List<? extends T> values = (List<? extends T>) var2.next();
         Iterator var4 = values.iterator();
         while (var4.hasNext()) {
            T value = (T) var4.next();
            if (value instanceof Integer i) {
               sum += i;
            }
         }
      }
      return sum;
   }

   public final static class Pair<K, V> {
      public final Map<K, List<V>> entries = new LinkedHashMap<>();
      public Pair() {
      }
   
      public Entry<K, List<V>> first() {
         return (Entry) this.entries.entrySet().iterator().next();
      }
   }
}
